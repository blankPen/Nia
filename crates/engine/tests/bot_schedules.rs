//! Bot-created scheduled tasks: the main chat creates and manages them from
//! the user's words, the engine runs them on time in their own session, and
//! the result comes back to the main chat as a quiet tip — never a user
//! message and never a fresh model turn.
#![cfg(unix)]

#[path = "support/bot_turn.rs"]
mod bot_turn;

use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use nia_engine::bot::BotDeps;
use nia_engine::{EngineCore, EngineProfile, HarnessId, default_registry};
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

fn deps(core: &EngineCore) -> BotDeps {
    BotDeps {
        bot: core.bot.clone(),
        workspace: core.workspace.clone(),
        repos: core.repos.clone(),
        doc_host: core.doc_host.clone(),
        sessions: core.sessions.clone(),
        channels: std::sync::Arc::new(nia_engine::bot::channel_host::from_env()),
        change_requests: core.change_requests.clone(),
    }
}

async fn create_bot(person: &nia_rpc::RpcClient, name: &str) -> (String, String) {
    let bot: Value = person
        .call(
            "CreateBot",
            json!({
                "name": name,
                "soul": "Keeps things tidy.",
                "harness": "mock",
                "policy": { "maxConcurrentTickets": 3 },
            }),
        )
        .await
        .unwrap();
    let bot_id = bot["id"].as_str().unwrap().to_owned();
    let home = bot["homeChatId"].as_str().expect("a main chat").to_owned();
    (bot_id, home)
}

#[tokio::test]
async fn bot_creates_lists_updates_runs_and_deletes_its_own_schedules() {
    let dir = tempfile::tempdir().unwrap();
    let core = open(dir.path());
    let person = memory_client(core.rpc_service());
    let (bot_id, home) = create_bot(&person, "Scheduler").await;
    let agent = memory_client(agent_service(core.rpc_service(), home.clone()));

    // A task the person made in the form is not the Bot's to see or touch.
    let form_task: Value = person
        .call(
            "CreateScheduledTask",
            json!({
                "name": "表单任务",
                "prompt": "整理日报",
                "schedule": { "kind": "interval", "everyMinutes": 30 },
            }),
        )
        .await
        .unwrap();
    let form_id = form_task["id"].as_str().unwrap().to_owned();
    assert!(form_task.get("botId").is_none(), "{form_task}");

    let quote_create = "每天早上 9 点帮我汇总一次昨天的提交";
    let quote_update = "把它改到每天 21:30";
    let quote_pause = "先停用一下";
    let quote_run = "立即运行一次给我看看";
    let quote_delete = "不对，删掉吧";
    let words = format!(
        "以后{quote_create}，记成定时任务；{quote_update}；{quote_pause}；{quote_run}；{quote_delete}。"
    );
    let turn = bot_turn::user_turn(&core, &home, &words).await;

    // Creating a schedule needs the current user's words, quoted verbatim,
    // and a real schedule.
    for quote in ["", "汇总", "帮我汇总昨天的提交", "bot_board"] {
        assert!(
            agent
                .call(
                    "BotScheduleCreate",
                    json!({
                        "botId": bot_id,
                        "name": "每日提交汇总",
                        "prompt": "汇总昨天的提交并写一份简短报告。",
                        "time": "09:00",
                        "request": quote,
                    }),
                )
                .await
                .is_err(),
            "quote {quote:?} should be rejected"
        );
    }
    let missing_schedule = agent
        .call(
            "BotScheduleCreate",
            json!({
                "botId": bot_id,
                "name": "每日提交汇总",
                "prompt": "汇总昨天的提交并写一份简短报告。",
                "request": quote_create,
            }),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(missing_schedule.contains("周期"), "{missing_schedule}");

    let created: Value = agent
        .call(
            "BotScheduleCreate",
            json!({
                "botId": bot_id,
                "name": "每日提交汇总",
                "prompt": "汇总昨天的提交并写一份简短报告。",
                "time": "09:00",
                "request": quote_create,
            }),
        )
        .await
        .unwrap();
    let task_id = created["id"].as_str().expect("a task id").to_owned();
    assert!(task_id.starts_with("st_"), "{created}");
    assert_eq!(created["name"], "每日提交汇总");
    assert_eq!(created["enabled"], true);
    assert_eq!(created["scheduleText"], "每天 09:00");
    assert_eq!(created["schedule"]["kind"], "daily");
    assert_eq!(created["schedule"]["time"], "09:00");
    let next_run = created["nextRunAt"].as_str().expect("a next run time");
    assert!(
        chrono::DateTime::parse_from_rfc3339(next_run).is_ok() && !next_run.ends_with('Z'),
        "next run is a local RFC3339 time: {next_run}"
    );
    assert_eq!(created["runCount"], 0);

    // The Bot only lists its own task, never the form's.
    let listed: Value = agent.call("BotScheduleList", json!({ "botId": bot_id })).await.unwrap();
    let ids: Vec<&str> = listed
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|row| row["id"].as_str())
        .collect();
    assert_eq!(ids, vec![task_id.as_str()], "{listed}");
    assert!(!ids.contains(&form_id.as_str()));

    // Editing the schedule needs a fresh verbatim quote.
    assert!(
        agent
            .call(
                "BotScheduleUpdate",
                json!({
                    "botId": bot_id,
                    "taskId": task_id,
                    "time": "21:30",
                    "request": "改到晚上",
                }),
            )
            .await
            .is_err()
    );
    let updated: Value = agent
        .call(
            "BotScheduleUpdate",
            json!({
                "botId": bot_id,
                "taskId": task_id,
                "time": "21:30",
                "request": quote_update,
            }),
        )
        .await
        .unwrap();
    assert_eq!(updated["scheduleText"], "每天 21:30");
    assert_ne!(updated["nextRunAt"], created["nextRunAt"]);

    // Pausing clears the next slot; the task stays listed.
    let paused: Value = agent
        .call(
            "BotScheduleUpdate",
            json!({
                "botId": bot_id,
                "taskId": task_id,
                "enabled": false,
                "request": quote_pause,
            }),
        )
        .await
        .unwrap();
    assert_eq!(paused["enabled"], false);
    assert!(paused["nextRunAt"].is_null(), "{paused}");

    // "Run now" from the Bot starts a run in its own chat, not the main chat.
    let run: Value = agent
        .call(
            "BotScheduleRun",
            json!({ "botId": bot_id, "taskId": task_id, "request": quote_run }),
        )
        .await
        .unwrap();
    let run_id = run["id"].as_str().expect("a run id").to_owned();
    assert_eq!(run["status"], "running");
    assert_eq!(run["trigger"], "manual");
    let run_chat = run["chatId"].as_str().expect("its own chat").to_owned();
    assert_ne!(run_chat, home);

    // Let the run finish; history is readable through the Bot tool.
    let mut finished = Value::Null;
    for _ in 0..150 {
        let runs: Value = agent
            .call(
                "BotScheduleRuns",
                json!({ "botId": bot_id, "taskId": task_id }),
            )
            .await
            .unwrap();
        let rows = runs.as_array().cloned().unwrap_or_default();
        if let Some(first) = rows.first()
            && first["status"] != "running"
        {
            finished = first.clone();
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(finished["id"], run_id, "the manual run finished: {finished}");
    assert_eq!(finished["status"], "ok", "{finished}");
    assert!(
        !finished["summary"].as_str().unwrap_or_default().trim().is_empty(),
        "{finished}"
    );

    // Another Bot can neither see nor delete it, even with its own user turn.
    let (other_id, other_home) = create_bot(&person, "Other").await;
    let other_agent = memory_client(agent_service(core.rpc_service(), other_home.clone()));
    let other_turn = bot_turn::user_turn(&core, &other_home, "把那个定时任务删掉吧").await;
    let other_list: Value = other_agent
        .call("BotScheduleList", json!({ "botId": other_id }))
        .await
        .unwrap();
    assert_eq!(other_list.as_array().map(Vec::len), Some(0), "{other_list}");
    let refused = other_agent
        .call(
            "BotScheduleDelete",
            json!({ "botId": other_id, "taskId": task_id, "request": "把那个定时任务删掉吧" }),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(refused.contains("只能管理自己创建的定时任务"), "{refused}");
    // And it cannot act as the first Bot either.
    assert!(
        other_agent
            .call("BotScheduleList", json!({ "botId": bot_id }))
            .await
            .is_err()
    );
    drop(other_turn);

    // The owner deletes its task with a verbatim quote.
    let deleted: Value = agent
        .call(
            "BotScheduleDelete",
            json!({ "botId": bot_id, "taskId": task_id, "request": quote_delete }),
        )
        .await
        .unwrap();
    assert_eq!(deleted["deleted"], true);
    let left: Value = agent.call("BotScheduleList", json!({ "botId": bot_id })).await.unwrap();
    assert_eq!(left.as_array().map(Vec::len), Some(0), "{left}");
    // The person's form task is untouched.
    assert!(core.bot.store().scheduled_task(&form_id).unwrap().is_some());
    drop(turn);
    core.shutdown().await;
}

#[tokio::test]
async fn a_due_schedule_runs_in_its_own_session_and_tips_the_main_chat() {
    let dir = tempfile::tempdir().unwrap();
    let core = open(dir.path());
    let person = memory_client(core.rpc_service());
    let (bot_id, home) = create_bot(&person, "Watcher").await;
    let agent = memory_client(agent_service(core.rpc_service(), home.clone()));

    let quote = "每分钟帮我检查一次服务状态";
    let turn = bot_turn::user_turn(&core, &home, &format!("{quote}，有结果告诉我。")).await;
    let created: Value = agent
        .call(
            "BotScheduleCreate",
            json!({
                "botId": bot_id,
                "name": "服务巡检",
                "prompt": "检查服务状态并报告异常。",
                "everyMinutes": 1,
                "request": quote,
            }),
        )
        .await
        .unwrap();
    let task_id = created["id"].as_str().unwrap().to_owned();
    assert_eq!(created["scheduleText"], "每 1 分钟");
    drop(turn);
    let home_before = core.sessions.last_request(&home).map(|request| request.prompt);

    // Make the task due now, the way the store would see a passed slot; the
    // supervisor tick (same function) picks it up from the ledger alone.
    let store = core.bot.store();
    store
        .advance_scheduled_task(&task_id, Some(Utc::now() - chrono::Duration::seconds(1)))
        .unwrap();
    nia_engine::bot::scheduled::tick(&deps(&core)).await;

    let mut run = None;
    for _ in 0..150 {
        let runs = store.scheduled_runs(Some(&task_id), 10).unwrap();
        if let Some(first) = runs.first()
            && !first.status.is_running()
        {
            run = Some(first.clone());
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let run = run.expect("the due task ran");
    assert_eq!(run.status.as_str(), "ok", "{run:?}");
    assert_eq!(run.trigger, "schedule");
    assert!(run.scheduled_for.is_some());
    assert!(run.summary.as_deref().is_some_and(|text| !text.trim().is_empty()));
    // The next slot moved forward; the ledger is the only source of truth.
    let after = store.scheduled_task(&task_id).unwrap().unwrap();
    assert!(after.next_run_at.is_some_and(|at| at > Utc::now()), "{after:?}");
    assert_eq!(after.run_count, 1);
    assert_eq!(after.last_run_status.map(|status| status.as_str()), Some("ok"));

    // It ran in a dedicated chat, not in the main chat.
    let run_chat = run.chat_id.clone().expect("the run's chat");
    assert_ne!(run_chat, home);
    assert!(core.workspace.chat(&run_chat).unwrap().is_some());

    // The run's instruction says it is unattended, not a user authorization,
    // and forbids approval-requiring actions.
    let run_entries = core
        .doc_host
        .open(&run_chat)
        .unwrap()
        .doc()
        .read_entries_shared()
        .unwrap();
    let instruction = run_entries
        .iter()
        .find_map(|entry| {
            entry.parts.iter().find_map(|part| match part {
                nia_doc::MessagePart::Text { text, .. } if text.contains("[定时任务]") => {
                    Some((entry.id.clone(), text.clone()))
                }
                _ => None,
            })
        })
        .expect("the run chat holds the task instruction");
    assert!(instruction.0.starts_with("bot-scheduled-"), "{}", instruction.0);
    assert!(instruction.1.contains("不是用户的新授权"), "{}", instruction.1);
    assert!(instruction.1.contains("合并 PR"), "{}", instruction.1);
    assert!(instruction.1.contains("需要人："), "{}", instruction.1);
    assert!(instruction.1.contains("检查服务状态并报告异常"), "{}", instruction.1);

    // The main chat gets a quiet tip appended, not a user message and not a
    // new model turn; it is addressed to the run so a duplicate cannot add a
    // second copy.
    let tip_id = format!("bot-scheduled-result-{}", run.id);
    let mut tip = None;
    for _ in 0..100 {
        let entries = core.doc_host.open(&home).unwrap().doc().read_entries_shared().unwrap();
        if let Some(entry) = entries.iter().find(|entry| entry.id == tip_id) {
            tip = Some(entry.clone());
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let tip = tip.expect("the main chat got the result tip");
    assert_eq!(tip.role, nia_doc::MessageRole::Assistant);
    let text = tip
        .parts
        .iter()
        .find_map(|part| match part {
            nia_doc::MessagePart::Text { text, .. } => Some(text.clone()),
            _ => None,
        })
        .unwrap_or_default();
    assert!(text.starts_with("[定时任务回报] 服务巡检\n"), "{text}");
    assert!(text.contains("触发时间："), "{text}");
    assert!(text.contains("已完成："), "{text}");
    // No model turn was started for the tip in the main chat (the only user
    // request there is still the one that created the task).
    let home_after = core.sessions.last_request(&home).map(|request| request.prompt);
    assert_eq!(home_before.is_some(), home_after.is_some());
    if let Some(prompt) = &home_after {
        assert!(!prompt.contains("[定时任务回报]"), "{prompt}");
    }
    // Re-notifying the same run is idempotent: still exactly one tip row.
    nia_engine::bot::scheduled::notify_result_tip(&deps(&core), &run.id);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let entries = core.doc_host.open(&home).unwrap().doc().read_entries_shared().unwrap();
    assert_eq!(entries.iter().filter(|entry| entry.id == tip_id).count(), 1);
    core.shutdown().await;
}
