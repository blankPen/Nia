//! 主会话「换脑」: manual rotation of a Bot's home chat through the engine.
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

async fn wait_idle(core: &EngineCore, chat_id: &str) {
    for _ in 0..200 {
        if !core.sessions.turn_in_flight(chat_id) {
            // Give the queue drain a beat to pick up anything just queued.
            tokio::time::sleep(Duration::from_millis(50)).await;
            if !core.sessions.turn_in_flight(chat_id) {
                return;
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("chat {chat_id} never went idle");
}

fn chat_text(core: &EngineCore, chat_id: &str) -> String {
    let handle = core.doc_host.open(chat_id).unwrap();
    let mut out = String::new();
    if let Ok(entries) = handle.doc().read_entries_shared() {
        for entry in entries {
            for part in &entry.parts {
                if let nia_doc::parts::MessagePart::Text { text, .. } = part {
                    out.push_str(&text);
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

async fn wait_for_text(core: &EngineCore, chat_id: &str, needle: &str) -> String {
    for _ in 0..200 {
        let text = chat_text(core, chat_id);
        if text.contains(needle) {
            return text;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("chat {chat_id} never showed {needle}: {}", chat_text(core, chat_id));
}

#[tokio::test]
async fn rotating_the_home_chat_archives_old_and_hands_over() {
    let dir = tempfile::tempdir().unwrap();
    let core = open(dir.path());
    let person = memory_client(core.rpc_service());

    let bot: Value = person
        .call(
            "CreateBot",
            json!({
                "name": "管家",
                "soul": "# 管家\n只做被要求的事。",
                "harness": "mock",
                "policy": { "maxConcurrentTickets": 3, "contextRotatePercent": 80 },
            }),
        )
        .await
        .unwrap();
    let bot_id = bot["id"].as_str().unwrap().to_owned();
    let folder = bot["folder"].as_str().unwrap().to_owned();
    let old_home = bot["homeChatId"].as_str().unwrap().to_owned();
    let root = EngineProfile::local(dir.path())
        .unwrap()
        .store_root()
        .join("bots")
        .join(&folder);

    // MEMORY.md with 250 lines: only the first 200 go into the packet.
    let memory: String = (0..250).map(|n| format!("- 2026-12-17 fact-{n}\n")).collect();
    std::fs::write(root.join("MEMORY.md"), memory).unwrap();

    // One open ticket, listed by its one-liner in the handover packet.
    let open = core
        .bot
        .store()
        .create_ticket(&nia_bot::NewTicket {
            bot_id: bot_id.clone(),
            title: "修登录".into(),
            branch_slug: String::new(),
            brief: String::new(),
            done_means: String::new(),
            request: String::new(),
            project: nia_proto::bot::ProjectBinding {
                space_id: "s".into(),
                alias: "nia".into(),
                base_branch: "main".into(),
                checkout: Default::default(),
                instructions: String::new(),
                max_concurrent: None,
            },
            requester: None,
            completion_policy: Default::default(),
        })
        .unwrap();
    assert_eq!(open.id, "NIA-1");

    wait_idle(&core, &old_home).await;

    // A turn in flight on the main chat: rotation is refused, nothing moves.
    core.doc_host
        .queue_message_with_behavior(&old_home, "/stream 2", Vec::new(), false)
        .unwrap();
    let mut busy = false;
    for _ in 0..100 {
        if core.sessions.turn_in_flight(&old_home) {
            busy = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(busy, "the main chat never started its long turn");
    let refused = person
        .call(
            "RotateBotHomeChat",
            json!({ "botId": bot_id, "fromChatId": old_home }),
        )
        .await;
    assert!(refused.is_err(), "must not rotate mid-turn: {refused:?}");
    assert_eq!(
        core.workspace.chat(&old_home).unwrap().unwrap().archived,
        false
    );
    wait_idle(&core, &old_home).await;

    // The person clicks the button.
    let rotated: Value = person
        .call(
            "RotateBotHomeChat",
            json!({ "botId": bot_id, "fromChatId": old_home }),
        )
        .await
        .unwrap();
    assert_eq!(rotated["rotated"], json!(true), "{rotated}");
    assert_eq!(rotated["previousChatId"], json!(old_home), "{rotated}");
    let new_home = rotated["chatId"].as_str().unwrap().to_owned();
    assert_ne!(new_home, old_home);

    // Ledger: home_chat_id moved; the Bot summary follows it.
    let row = core.bot.store().bot(&bot_id).unwrap().unwrap();
    assert_eq!(row.home_chat_id.as_deref(), Some(new_home.as_str()));
    let listed: Value = person
        .call("ListBots", json!({}))
        .await
        .unwrap();
    let bot_row = listed
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["id"] == bot_id))
        .unwrap_or_else(|| panic!("no bot in {listed}"));
    assert_eq!(bot_row["homeChatId"], json!(new_home), "{bot_row}");
    assert_eq!(
        bot_row["policy"]["contextRotatePercent"],
        json!(80),
        "{bot_row}"
    );

    // Old chat archived (still there, still flagged as the Bot's old home);
    // new chat is a top-level chat of the same Bot, in the Bot's folder.
    let old = core.workspace.chat(&old_home).unwrap().unwrap();
    assert!(old.archived, "the old home chat is archived");
    assert_eq!(old.bot_id.as_deref(), Some(bot_id.as_str()));
    let new = core.workspace.chat(&new_home).unwrap().unwrap();
    assert!(!new.archived);
    assert_eq!(new.parent_chat_id, None, "new home is top-level");
    assert_eq!(new.bot_id.as_deref(), Some(bot_id.as_str()));
    assert_eq!(new.cwd.as_deref(), Some(root.to_string_lossy().as_ref()));

    // Handover packet: rotation note, SOUL.md full text, MEMORY.md first 200
    // lines, open ticket one-liner.
    let packet = wait_for_text(&core, &new_home, "[换脑]").await;
    assert!(packet.contains("只做被要求的事"), "{packet}");
    assert!(packet.contains("fact-199"), "{packet}");
    assert!(!packet.contains("fact-200"), "memory is cut at 200 lines: {packet}");
    assert!(packet.contains("NIA-1 · 修登录 · 待办"), "{packet}");
    assert!(packet.contains(&old_home), "{packet}");

    // Retrying the same click is safe: no second chat, no second packet.
    wait_idle(&core, &new_home).await;
    let retry: Value = person
        .call(
            "RotateBotHomeChat",
            json!({ "botId": bot_id, "fromChatId": old_home }),
        )
        .await
        .unwrap();
    assert_eq!(retry["rotated"], json!(false), "{retry}");
    assert_eq!(retry["chatId"], json!(new_home), "{retry}");
    let after = chat_text(&core, &new_home);
    assert_eq!(after.matches("[换脑]").count(), 1, "{after}");

    // The Bot's own agent is recognized in the new home chat, not the old.
    let agent_new = memory_client(agent_service(core.rpc_service(), new_home.clone()));
    let tickets: Value = agent_new
        .call("ListTickets", json!({ "botId": bot_id }))
        .await
        .unwrap();
    assert_eq!(tickets.as_array().map(|rows| rows.len()), Some(1), "{tickets}");
    let agent_old = memory_client(agent_service(core.rpc_service(), old_home.clone()));
    assert!(
        agent_old
            .call("ListTickets", json!({ "botId": bot_id }))
            .await
            .is_err(),
        "the archived chat is no longer a Bot main chat"
    );

    // Replying in the old chat revives it as an ordinary chat, but never
    // takes the home chat back.
    core.doc_host
        .queue_message_with_behavior(&old_home, "又说话了", Vec::new(), false)
        .unwrap();
    assert!(
        !core.workspace.chat(&old_home).unwrap().unwrap().archived,
        "sending revives the archived chat"
    );
    assert_eq!(
        core.bot.store().bot(&bot_id).unwrap().unwrap().home_chat_id.as_deref(),
        Some(new_home.as_str())
    );
    assert!(core
        .bot
        .store()
        .bot_for_home_chat(&old_home)
        .unwrap()
        .is_none());
    assert!(core
        .bot
        .store()
        .bot_for_home_chat(&new_home)
        .unwrap()
        .is_some());
    assert!(
        agent_old
            .call("ListTickets", json!({ "botId": bot_id }))
            .await
            .is_err(),
        "reviving the old chat does not make it the Bot's home again"
    );

    // Threshold is configurable through the Bot policy, with validation.
    let updated: Value = person
        .call(
            "UpdateBot",
            json!({
                "botId": bot_id,
                "policy": {
                    "maxConcurrentTickets": 3,
                    "maxOpenTickets": 20,
                    "access": "full-access",
                    "sandbox": "workspace-write",
                    "contextRotatePercent": 90,
                },
            }),
        )
        .await
        .unwrap();
    assert_eq!(updated["policy"]["contextRotatePercent"], json!(90));
    let fetched: Value = person
        .call("GetBot", json!({ "botId": bot_id }))
        .await
        .unwrap();
    assert_eq!(fetched["policy"]["contextRotatePercent"], json!(90));
    let bad = person
        .call(
            "UpdateBot",
            json!({
                "botId": bot_id,
                "policy": {
                    "maxConcurrentTickets": 3,
                    "maxOpenTickets": 20,
                    "access": "full-access",
                    "sandbox": "workspace-write",
                    "contextRotatePercent": 0,
                },
            }),
        )
        .await;
    assert!(bad.is_err(), "0% is refused: {bad:?}");
}

#[tokio::test]
async fn ticket_opened_after_rotation_runs_and_reports_to_new_home() {
    // Pace the mock turn so a worker is still mid-run when the swap lands.
    unsafe { std::env::set_var("NIA_MOCK_DELAY_MS", "150") };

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
                "name": "Repo keeper",
                "soul": "Keeps tests green.",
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
    let old_home = bot["homeChatId"].as_str().unwrap().to_owned();
    wait_idle(&core, &old_home).await;

    let new = |id: &str| -> Value {
        json!({
            "botId": bot_id,
            "title": id,
            "request": id,
            "brief": "Fix the test.",
            "doneMeans": "Tests pass.",
        })
    };
    let open = |id: &str| -> Value {
        json!({ "ticketId": id })
    };

    // A worker already running before the swap.
    let before: Value = person.call("CreateTicket", new("before")).await.unwrap();
    let before_id = before["id"].as_str().unwrap().to_owned();
    let mut running = before;
    for _ in 0..200 {
        let reply: Value = person.call("GetTicket", open(&before_id)).await.unwrap();
        running = reply["ticket"].clone();
        if running["workerChatId"].is_string() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let before_worker = running["workerChatId"]
        .as_str()
        .expect("a running worker chat")
        .to_owned();
    let before_chat = core.workspace.chat(&before_worker).unwrap().unwrap();
    assert_eq!(before_chat.parent_chat_id, None, "worker stays top-level");
    assert_eq!(before_chat.bot_id, None, "worker is not a home chat");
    assert!(core.sessions.turn_in_flight(&before_worker));

    // The swap leaves that worker alone: same chat, same parent, not archived.
    let rotated: Value = person
        .call(
            "RotateBotHomeChat",
            json!({ "botId": bot_id, "fromChatId": old_home }),
        )
        .await
        .unwrap();
    let new_home = rotated["chatId"].as_str().unwrap().to_owned();
    let after_chat = core.workspace.chat(&before_worker).unwrap().unwrap();
    assert_eq!(after_chat.parent_chat_id, None);
    assert_eq!(after_chat.bot_id, None);
    assert!(!after_chat.archived, "the worker is not archived by the swap");
    assert!(
        core.sessions.turn_in_flight(&before_worker),
        "the running worker is not interrupted"
    );

    // Its report now lands in the new home chat, not the old one.
    let new_text = wait_for_text(&core, &new_home, "[工单回报]").await;
    assert!(new_text.contains(&before_id), "{new_text}");
    wait_idle(&core, &new_home).await;

    // A ticket opened after the swap also runs and reports to the new home.
    let agent = memory_client(agent_service(core.rpc_service(), new_home.clone()));
    let turn = bot_turn::user_turn(&core, &new_home, "after").await;
    assert!(turn.wire.contains(&before_id));
    let after: Value = agent.call("CreateTicket", new("after")).await.unwrap();
    drop(turn);
    let after_id = after["id"].as_str().unwrap().to_owned();
    let worker = {
        let mut ticket = after;
        for _ in 0..200 {
            let reply: Value = person.call("GetTicket", open(&after_id)).await.unwrap();
            ticket = reply["ticket"].clone();
            if ticket["workerChatId"].is_string() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        ticket["workerChatId"]
            .as_str()
            .expect("a worker chat")
            .to_owned()
    };
    let worker_chat = core.workspace.chat(&worker).unwrap().unwrap();
    assert_eq!(worker_chat.parent_chat_id, None, "worker stays top-level");
    assert_eq!(worker_chat.bot_id, None, "worker is not a home chat");
    assert!(!worker_chat.archived);

    for _ in 0..240 {
        let reply: Value = person.call("GetTicket", open(&after_id)).await.unwrap();
        if reply["ticket"]["status"] == "done" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let new_text = wait_for_text(&core, &new_home, &after_id).await;
    assert!(new_text.contains("[工单回报]"), "{new_text}");
    let old_text = chat_text(&core, &old_home);
    assert!(
        !old_text.contains("[工单回报]"),
        "old home must not receive new ticket reports: {old_text}"
    );
    unsafe { std::env::remove_var("NIA_MOCK_DELAY_MS") };
}
