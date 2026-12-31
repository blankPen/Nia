//! A Bot's background task: subagent-like long work started from the home
//! chat, without a ticket, finishing with a notice back in the home chat.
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

async fn task_until(rpc: &nia_rpc::RpcClient, task_id: &str, wanted: &[&str]) -> Value {
    let mut last = Value::Null;
    for _ in 0..120 {
        let task: Value = rpc
            .call("GetBotTask", json!({ "taskId": task_id }))
            .await
            .unwrap();
        let status = task["status"].as_str().unwrap_or_default().to_owned();
        if wanted.contains(&status.as_str()) {
            return task;
        }
        last = task;
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("background task never reached {wanted:?}; last: {last}");
}

#[tokio::test]
async fn a_background_task_runs_outside_tickets_and_reports_back() {
    let dir = tempfile::tempdir().unwrap();
    let core = open(dir.path());
    let person = memory_client(core.rpc_service());
    let bot: Value = person
        .call(
            "CreateBot",
            json!({
                "name": "Researcher",
                "soul": "Looks things up.",
                "harness": "mock",
                "policy": { "maxConcurrentTickets": 3 },
            }),
        )
        .await
        .unwrap();
    let bot_id = bot["id"].as_str().unwrap().to_owned();
    let home = bot["homeChatId"].as_str().expect("a main chat").to_owned();
    let agent = memory_client(agent_service(core.rpc_service(), home.clone()));
    let words = "帮我查一下这个库的协议是什么，查完告诉我。";
    let turn = bot_turn::user_turn(&core, &home, words).await;

    // A quote that is not the current user turn cannot start a task.
    for quote in ["", "查一下", "bot_board"] {
        assert!(
            agent
                .call(
                    "CreateBotTask",
                    json!({
                        "botId": bot_id,
                        "title": "查协议",
                        "instructions": "读 README 并总结。",
                        "request": quote,
                    }),
                )
                .await
                .is_err(),
            "quote {quote:?} should be rejected"
        );
    }

    let task: Value = agent
        .call(
            "CreateBotTask",
            json!({
                "botId": bot_id,
                "title": "查协议",
                "instructions": "读 README 并总结。",
                "request": "这个库的协议",
            }),
        )
        .await
        .unwrap();
    let task_id = task["id"].as_str().expect("a task id").to_owned();
    assert_eq!(task_id, "bg-1");
    assert_eq!(task["request"], words, "the full user words are kept");
    assert_eq!(task["status"], "running");
    let chat_id = task["chatId"].as_str().expect("a task chat").to_owned();
    assert!(core.workspace.chat(&chat_id).unwrap().is_some());
    // Let the home turn end so the finished-task notice can be delivered.
    drop(turn);

    // No ticket was opened for it.
    let tickets: Value = agent.call("ListTickets", json!({ "botId": bot_id })).await.unwrap();
    assert_eq!(tickets.as_array().map(Vec::len), Some(0), "{tickets}");

    // The task finishes in its own chat; the result is kept on the task.
    let done = task_until(&agent, &task_id, &["done", "failed"]).await;
    assert_eq!(done["status"], "done", "{done}");
    let result = done["result"].as_str().unwrap_or_default();
    assert!(!result.trim().is_empty(), "a finished task has a result: {done}");

    // The list and watch expose it as a summary with a chat to open.
    let listed: Value = agent
        .call("ListBotTasks", json!({ "botId": bot_id }))
        .await
        .unwrap();
    let rows = listed.as_array().cloned().unwrap_or_default();
    assert_eq!(rows.len(), 1, "{listed}");
    assert_eq!(rows[0]["id"], task_id);
    assert_eq!(rows[0]["chatId"], chat_id);
    assert!(
        !rows[0]["resultSummary"].as_str().unwrap_or_default().is_empty(),
        "{listed}"
    );

    // A short notice is added to the home chat without starting a new turn.
    let mut notified = false;
    for _ in 0..120 {
        let entries = core.doc_host.open(&home).unwrap().doc().read_entries_shared().unwrap();
        if entries.iter().any(|entry| entry.id == format!("bot-task-result-{bot_id}-{task_id}")) {
            notified = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(notified, "the home chat was never told about the finished task");
    assert!(!core.sessions.last_request(&home).is_some_and(|request| request.prompt.contains("[后台任务回报]")));
}

#[tokio::test]
async fn terminal_task_notices_resume_after_restart_without_duplicate_chat_rows() {
    let dir = tempfile::tempdir().unwrap();
    let core = open(dir.path());
    let person = memory_client(core.rpc_service());
    let bot: Value = person.call("CreateBot", json!({
        "name": "Researcher", "soul": "Reports research.", "harness": "mock",
    })).await.unwrap();
    let bot_id = bot["id"].as_str().unwrap();
    let home = bot["homeChatId"].as_str().unwrap();
    core.shutdown().await;

    let store = core.bot.store();
    let make_task = |title: &str| store.create_task(&nia_bot::NewBotTask {
        bot_id: bot_id.to_owned(), title: title.into(), prompt: "读资料".into(),
        request: "查一下资料".into(), project: None, space_id: None,
        cwd: dir.path().to_string_lossy().into_owned(), chat_id: uuid::Uuid::new_v4().to_string(),
    }).unwrap();
    let missing = make_task("尚未通知");
    let recorded = make_task("已有通知");
    for task in [&missing, &recorded] {
        store.finish_task(&task.id, nia_proto::bot::BotTaskStatus::Done, Some("已有研究结果"), None).unwrap();
    }
    assert_eq!(store.due_task_notices().unwrap().len(), 2);
    let missing_id = format!("bot-task-result-{bot_id}-{}", missing.id);
    let recorded_id = format!("bot-task-result-{bot_id}-{}", recorded.id);
    core.doc_host.open(home).unwrap().doc().push_message(&nia_doc::SessionMessageEntry {
        id: recorded_id.clone(), role: nia_doc::MessageRole::Assistant,
        parts: vec![nia_doc::MessagePart::Text { id: "text".into(), text: "已有研究结果".into() }],
        created_at: chrono::Utc::now().timestamp_millis(), device_id: core.device_id.clone(),
        status: Some(nia_doc::MessageStatus::Complete), continuation_of: None, duration_ms: None,
    }).unwrap();
    core.doc_host.flush_all();
    drop(person);
    drop(core);

    let restarted = open(dir.path());
    tokio::time::timeout(Duration::from_secs(10), async {
        while !restarted.bot.store().due_task_notices().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }).await.expect("the supervisor flushes remaining notices");
    let handle = restarted.doc_host.open(home).unwrap();
    let entries = handle.doc().read_entries_shared().unwrap();
    for id in [missing_id, recorded_id] {
        assert_eq!(entries.iter().filter(|entry| entry.id == id).count(), 1);
    }
    assert!(restarted.sessions.last_request(home).is_none());
    restarted.shutdown().await;
}
