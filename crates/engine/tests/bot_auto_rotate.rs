//! 主会话超限自动「换脑」: a full Bot home chat rotates itself after its turn
//! settles, hands over a compressed digest, and leaves running workers alone.
//! Also checks the old home stays archived/readable and later reports go to
//! the new home chat.
#![cfg(unix)]

use std::sync::Arc;
use std::time::Duration;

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
    for _ in 0..300 {
        let text = chat_text(core, chat_id);
        if text.contains(needle) {
            return text;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("chat {chat_id} never showed {needle}: {}", chat_text(core, chat_id));
}

#[tokio::test]
async fn a_full_home_chat_rotates_itself_and_hands_over_the_digest() {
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
                "name": "管家",
                "soul": "# 管家\n只做被要求的事。",
                "harness": "mock",
                "policy": { "maxConcurrentTickets": 3, "contextRotatePercent": 80 },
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
    for _ in 0..200 {
        if !core.sessions.turn_in_flight(&old_home) {
            // Give the queue drain a beat to pick up the opening turn.
            tokio::time::sleep(Duration::from_millis(50)).await;
            if !core.sessions.turn_in_flight(&old_home) {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // Seed a long history on the old home chat without running 100 turns.
    let handle = core.doc_host.open(&old_home).unwrap();
    for n in 0..105 {
        handle
            .write_user_message(&format!("hist-{n}"), &format!("历史消息 {n} 讨论 NIA-8"), n as i64)
            .unwrap();
    }
    drop(handle);

    // A worker already running before the rotation: its turn is paced so it
    // is still mid-run when the home chat rotates.
    unsafe { std::env::set_var("NIA_MOCK_DELAY_MS", "1500") };
    let created: Value = person
        .call(
            "CreateTicket",
            json!({
                "botId": bot_id,
                "title": "慢活",
                "request": "慢活",
                "brief": "Fix the test.",
                "doneMeans": "Tests pass.",
            }),
        )
        .await
        .unwrap();
    let ticket_id = created["id"].as_str().unwrap().to_owned();
    let mut worker = String::new();
    for _ in 0..200 {
        let reply: Value = person
            .call("GetTicket", json!({ "ticketId": ticket_id }))
            .await
            .unwrap();
        if let Some(id) = reply["ticket"]["workerChatId"].as_str() {
            worker = id.to_owned();
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!worker.is_empty(), "the worker never started");
    assert!(core.sessions.turn_in_flight(&worker));
    // Keep the home trigger turn instant while the worker's paced turn runs.
    unsafe { std::env::remove_var("NIA_MOCK_DELAY_MS") };

    // A normal message ends a turn on the full home chat; the turn-end hook
    // rotates it.
    core.doc_host
        .queue_message_with_behavior(&old_home, "最后确认一下", Vec::new(), false)
        .unwrap();
    let mut new_home = String::new();
    for _ in 0..200 {
        let row = core.bot.store().bot(&bot_id).unwrap().unwrap();
        if let Some(home) = row.home_chat_id
            && home != old_home
        {
            new_home = home;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(!new_home.is_empty(), "the home chat never auto-rotated");

    // The running worker was not interrupted or archived.
    let worker_chat = core.workspace.chat(&worker).unwrap().unwrap();
    assert!(!worker_chat.archived, "the worker is not archived");
    assert_eq!(worker_chat.bot_id, None, "worker is not a home chat");
    assert_eq!(worker_chat.parent_chat_id, None, "worker stays top-level");

    // Old home archived but still readable with its history.
    let old = core.workspace.chat(&old_home).unwrap().unwrap();
    assert!(old.archived, "the old home chat is archived");
    assert_eq!(old.bot_id.as_deref(), Some(bot_id.as_str()));
    let old_entries = core
        .doc_host
        .open(&old_home)
        .unwrap()
        .doc()
        .read_entries_shared()
        .unwrap();
    assert!(old_entries.iter().any(|e| e.id == "hist-0"));

    // New home carries the handover packet with soul, open ticket, reason,
    // and a compressed digest of the old conversation.
    let packet = wait_for_text(&core, &new_home, "[换脑]").await;
    assert!(packet.contains("只做被要求的事"), "{packet}");
    assert!(packet.contains("换脑原因："), "{packet}");
    assert!(packet.contains("近期脉络（旧会话压缩摘要）"), "{packet}");
    assert!(packet.contains("最后确认一下"), "{packet}");
    assert!(packet.contains("涉及 Issue：NIA-8"), "{packet}");
    assert!(packet.contains("NIA-1 · 慢活"), "{packet}");
    // The digest is bounded: it doesn't carry all 105 seeded messages whole.
    assert!(packet.chars().count() < 12_000, "packet too long: {}", packet.chars().count());

    // The worker's report lands in the new home, not the old one.
    let reported = wait_for_text(&core, &new_home, "[Issue 回报]").await;
    assert!(reported.contains(&ticket_id), "{reported}");
    assert!(!chat_text(&core, &old_home).contains("[Issue 回报]"));
}
