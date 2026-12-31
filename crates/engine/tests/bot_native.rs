//! 原生前台在引擎里的装配：脚本化模型 + 真实账本/文件夹/BotDeps。
#![cfg(unix)]

use std::path::Path;
use std::sync::{Arc, Mutex};

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use nia_doc::{MessagePart, MessageRole, MessageStatus, SessionMessageEntry};
use nia_engine::bot::BotDeps;
use nia_engine::bot::native::{
    NativeFrontDesk, NativeHarness, NativeTurnInput, TurnLog, credential_store_path,
    load_credential, model_for_bot, resolve_credential, save_credential,
};
use nia_engine::{EngineCore, EngineProfile, HarnessId, default_registry};
use nia_frontdesk::agent::AgentEvent;
use nia_frontdesk::executor::AskUserFn;
use nia_frontdesk::model::{
    ChatModel, Message, ModelError, ModelRequest, ModelStream, StreamEvent,
};
use nia_frontdesk::tools::{
    BOT_ASK_QUESTION, BOT_HISTORY_SEARCH, BOT_MEMORY_REMEMBER, BOT_MEMORY_SEARCH, BOT_REQUEST_GET,
    BOT_REQUEST_PLAN, BOT_SKILL_INSTALL, BOT_SKILL_LIST, BOT_SKILL_READ, BOT_TICKET_ANSWER,
    BOT_TICKET_CANCEL, BOT_TICKET_CREATE, BOT_TICKET_STEER, BOT_TICKET_UPDATE,
    BOT_SCHEDULE_CREATE, BOT_SCHEDULE_LIST, BOT_SCHEDULE_UPDATE,
};
use nia_frontdesk::testing::{ScriptedModel, reply, tool_turn};
use futures::StreamExt;
use futures::stream::BoxStream;
use nia_harness::{Harness, HarnessError, RunControls};
use nia_proto::bot::{FrontDeskRuntime, NativeProvider};
use nia_proto::{
    AgentEvent as ProtoAgentEvent, Bot, BotPolicy, DoneStatus, HarnessId as ProtoHarnessId,
    Model, ProjectBinding, ReasoningLevel, RunRequest, SessionStatus, SteeringMode,
    ToolCall as ProtoToolCall, UserInputAnswer, UserInputQuestion,
};
use serde_json::json;

fn open(dir: &Path) -> EngineCore {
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

struct Fixture {
    _dir: tempfile::TempDir,
    core: EngineCore,
    bot: Bot,
    frontdesk: NativeFrontDesk,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let core = open(dir.path());
    core.workspace
        .create_space(
            "space_nia",
            &core.device_id,
            dir.path().to_string_lossy().as_ref(),
            Some("nia".into()),
            true,
        )
        .unwrap();
    let bot = Bot {
        id: "bot_native".into(),
        name: "管家".into(),
        folder: "butler".into(),
        harness: ProtoHarnessId::ClaudeCode,
        model: None,
        home_chat_id: Some("home".into()),
        policy: BotPolicy::default(),
        projects: vec![ProjectBinding {
            space_id: "space_nia".into(),
            alias: "nia".into(),
            base_branch: "main".into(),
            checkout: nia_proto::bot::CheckoutMode::Worktree,
            instructions: "测试用 npm test".into(),
        }],
        paused: true,
        avatar: None,
        device_id: None,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
    };
    core.bot.store().upsert_bot(&bot).unwrap();
    let files = nia_bot::BotFiles::new(core.bot.folder(&bot.folder));
    files.create("管家").unwrap();
    files.write_soul("# 管家\n只说真话，做事前先开单。").unwrap();
    files
        .remember(nia_bot::MemoryLine {
            at: "2026-12-20".into(),
            text: "用户偏好：改完不要自动提交".into(),
            source: "owner".into(),
            topic: None,
        })
        .unwrap();
    let frontdesk = NativeFrontDesk::new(deps(&core), bot.clone());
    Fixture {
        _dir: dir,
        core,
        bot,
        frontdesk,
    }
}

#[tokio::test]
async fn first_turn_injects_board_memory_and_reports_receipt() {
    let fx = fixture();
    let model = Arc::new(ScriptedModel::new(vec![
        tool_turn(
            "我来开单。",
            "call_1",
            BOT_TICKET_CREATE,
            json!({
                "title": "修导出失败",
                "request": "修一下导出失败，别提交",
                "project": "nia",
                "brief": "保留改动"
            }),
        ),
        reply("NIA-1 已排队，我会保留改动，不提交。"),
    ]));
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let outcome = fx
        .frontdesk
        .run_turn(
            model.clone(),
            NativeTurnInput::user("turn_1", "msg_1", "修一下导出失败，别提交"),
            Some(tx),
        )
        .await
        .unwrap();
    assert_eq!(outcome.rounds, 2);
    assert_eq!(outcome.reply, "NIA-1 已排队，我会保留改动，不提交。");
    assert_eq!(outcome.tool_calls.len(), 1);
    assert!(
        outcome.tool_calls[0]
            .receipt
            .as_deref()
            .unwrap_or("")
            .contains("NIA-1 待办")
    );
    assert!(!outcome.recalled_ids.is_empty(), "memory should be recalled");
    assert!(outcome.memory_tokens > 0);
    // 第一轮请求里既有任务板，也有召回记忆，但记忆不在缓存友好的系统提示里。
    let first = &model.requests()[0];
    let user_text = first.messages.last().unwrap().text();
    assert!(user_text.contains("<bot_board"));
    assert!(user_text.contains("nia"));
    assert!(user_text.contains("<bot_memory"));
    assert!(user_text.contains("不要自动提交"));
    assert!(first.system.contains("只说真话"));
    assert!(!first.system.contains("不要自动提交"));
    // Issue 已落账本，原话完整。
    let tickets = fx.core.bot.store().tickets(&fx.bot.id, None).unwrap();
    assert_eq!(tickets.len(), 1);
    assert_eq!(tickets[0].request, "修一下导出失败，别提交");
    assert_eq!(tickets[0].project.alias, "nia");
    // 回执事件先于最终文本到达。
    let mut receipts = Vec::new();
    while let Ok(event) = rx.try_recv() {
        if let AgentEvent::ToolFinished {
            receipt: Some(receipt),
            ..
        } = event
        {
            receipts.push(receipt);
        }
    }
    assert!(receipts.iter().any(|r| r.contains("NIA-1 待办")));
    // 日志落盘，下一轮历史能接上。
    let log = TurnLog::new(&fx.frontdesk.files());
    let turns = log.load();
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].user_text, "修一下导出失败，别提交");
    assert!(log.history().len() > 1);
}

#[tokio::test]
async fn duplicate_message_id_reuses_ticket_and_non_verbatim_request_is_allowed() {
    let fx = fixture();
    let model = Arc::new(ScriptedModel::new(vec![
        tool_turn(
            "",
            "c1",
            BOT_TICKET_CREATE,
            json!({"title":"修导出","request":"修一下导出失败，别提交","project":"nia"}),
        ),
        reply("NIA-1 已排队。"),
        tool_turn(
            "",
            "c2",
            BOT_TICKET_CREATE,
            json!({"title":"修导出","request":"修一下导出失败，别提交","project":"nia"}),
        ),
        reply("沿用 NIA-1。"),
    ]));
    let input = NativeTurnInput::user("turn_dup", "msg_same", "修一下导出失败，别提交");
    fx.frontdesk
        .run_turn(model.clone(), input.clone(), None)
        .await
        .unwrap();
    let second = fx
        .frontdesk
        .run_turn(model.clone(), input, None)
        .await
        .unwrap();
    assert_eq!(
        fx.core.bot.store().tickets(&fx.bot.id, None).unwrap().len(),
        1
    );
    let tool_out = &second.tool_calls[0].output;
    assert!(tool_out.contains("\"reused\":true"), "{tool_out}");
    assert!(second.reply.contains("沿用"));

    // request 不再要求逐字等于本轮原话：Bot 写下自己理解到的需求
    // （这里甚至是另一句话）也可以开单，但新工单必须记下本轮用户消息作为溯源。
    let paraphrased = Arc::new(ScriptedModel::new(vec![
        tool_turn(
            "",
            "c3",
            BOT_TICKET_CREATE,
            json!({
                "title": "再修一次导出并清理测试",
                "request": "按你的理解把导出修好",
                "project": "nia"
            }),
        ),
        reply("NIA-2 已排队。"),
    ]));
    let outcome = fx
        .frontdesk
        .run_turn(
            paraphrased,
            NativeTurnInput::user("turn_paraphrase", "msg_bad", "修一下导出失败，别提交"),
            None,
        )
        .await
        .unwrap();
    assert!(!outcome.tool_calls[0].is_error, "{}", outcome.tool_calls[0].output);
    let tickets = fx.core.bot.store().tickets(&fx.bot.id, None).unwrap();
    assert_eq!(tickets.len(), 2);
    let linked = tickets.iter().find(|ticket| ticket.id != "NIA-1").unwrap();
    assert_eq!(linked.request, "按你的理解把导出修好");
    let events = fx.core.bot.store().events(&linked.id).unwrap();
    let provenance = events.iter().find(|event| event.kind == "request").expect("provenance event");
    assert_eq!(provenance.data["messageId"], "msg_bad");
    assert_eq!(provenance.data["userWords"], "修一下导出失败，别提交");
    assert_eq!(provenance.data["verbatim"], false);
}

#[tokio::test]
async fn anaphoric_short_turn_creates_ticket_and_traces_to_request_id() {
    let fx = fixture();
    let words = "单独开一个工单重新好好设计实现下吧";
    let incoming = nia_bot::intake::Incoming {
        bot_id: fx.bot.id.clone(),
        chat_id: "home".into(),
        message_id: "msg_short".into(),
        origin: nia_bot::intake::Origin::Desktop {
            device_id: fx.core.workspace.device_id().to_owned(),
        },
        text_fingerprint: nia_bot::intake::words_fingerprint(words),
        text: words.into(),
        attachments: vec![],
        projects: fx.bot.projects.clone(),
        worker: None,
    };
    let request = fx.core.bot.store().accept_request(&incoming).unwrap();
    fx.core.bot.store().finish_request_handoff(&request.id, None).unwrap();
    let model = Arc::new(ScriptedModel::new(vec![
        tool_turn(
            "",
            "c1",
            BOT_TICKET_CREATE,
            json!({
                "title": "结论短格式与可点选项",
                "brief": "用户希望 Bot 有结论时尽量给 2~3 个可点选项（例如合并代码），重新设计并实现选择卡片：可持久化、跨设备、点击即作为一次明确的用户输入生效。",
                "doneMeans": "主会话能渲染可点选项并回流为一次用户输入；跨设备可见且重启后可点",
                "request": "现在 Nia Bot 当有结论之后总是会给我一大段结论……\n\n单独开一个工单重新好好设计实现下吧",
                "project": "nia",
            }),
        ),
        reply("NIA-1 已排队。"),
    ]));
    let outcome = fx
        .frontdesk
        .run_turn(
            model,
            NativeTurnInput::user("turn_short", "msg_short", words),
            None,
        )
        .await
        .unwrap();
    assert!(!outcome.tool_calls[0].is_error, "{}", outcome.tool_calls[0].output);
    let tickets = fx.core.bot.store().tickets(&fx.bot.id, None).unwrap();
    assert_eq!(tickets.len(), 1);
    assert!(tickets[0].request.contains("单独开一个工单重新好好设计实现下吧"));
    let events = fx.core.bot.store().events(&tickets[0].id).unwrap();
    let provenance = events.iter().find(|event| event.kind == "request").expect("provenance event");
    assert_eq!(provenance.data["messageId"], "msg_short");
    assert_eq!(provenance.data["requestId"], request.id.as_str());
    assert_eq!(provenance.data["userWords"], words);
    assert_eq!(provenance.data["verbatim"], false);
}

#[tokio::test]
async fn request_plan_accepts_project_alias_and_paraphrased_locator() {
    let fx = fixture();
    let words = "单独开一个工单重新好好设计实现下吧";
    let incoming = nia_bot::intake::Incoming {
        bot_id: fx.bot.id.clone(),
        chat_id: "home".into(),
        message_id: "msg_plan".into(),
        origin: nia_bot::intake::Origin::Desktop {
            device_id: fx.core.workspace.device_id().to_owned(),
        },
        text_fingerprint: nia_bot::intake::words_fingerprint(words),
        text: words.into(),
        attachments: vec![],
        projects: fx.bot.projects.clone(),
        worker: None,
    };
    let request = fx.core.bot.store().accept_request(&incoming).unwrap();
    fx.core.bot.store().finish_request_handoff(&request.id, None).unwrap();
    let handle = fx.core.doc_host.open("home").unwrap();
    handle
        .doc()
        .push_message(&SessionMessageEntry {
            id: "msg_plan".into(),
            role: MessageRole::User,
            parts: vec![MessagePart::Text { id: "text".into(), text: words.into() }],
            created_at: chrono::Utc::now().timestamp_millis(),
            device_id: fx.core.workspace.device_id().to_owned(),
            status: Some(MessageStatus::Complete),
            continuation_of: None,
            duration_ms: None,
        })
        .unwrap();
    let model = Arc::new(ScriptedModel::new(vec![
        tool_turn("", "g1", BOT_REQUEST_GET, json!({})),
        tool_turn(
            "",
            "p1",
            BOT_REQUEST_PLAN,
            json!({
                "requestId": request.id,
                "items": [{
                    "goal": "结论短格式与可点选项",
                    "scope": "bot 提示词与主会话选择卡片",
                    "project": "nia",
                    "acceptance": "选项可点且点击即授权",
                    "sourceRef": "上一轮说的结论短格式与 AskQuestion 式选项"
                }]
            }),
        ),
        tool_turn("", "g2", BOT_REQUEST_GET, json!({})),
        reply("已登记规划。"),
    ]));
    let outcome = fx
        .frontdesk
        .run_turn(
            model,
            NativeTurnInput::user("turn_plan", "msg_plan", words),
            None,
        )
        .await
        .unwrap();
    assert_eq!(outcome.tool_calls.len(), 3);
    for call in &outcome.tool_calls {
        assert!(!call.is_error, "{}: {}", call.name, call.output);
    }
    assert!(outcome.tool_calls[0].output.contains("\"items\":[]"), "{}", outcome.tool_calls[0].output);
    let after: serde_json::Value = serde_json::from_str(&outcome.tool_calls[2].output).unwrap();
    assert_eq!(after["planRev"], 1);
    assert_eq!(after["items"][0]["proposal"]["project"], "space_nia");
    assert!(after["items"][0]["itemId"].is_string(), "{after}");
}

#[tokio::test]
async fn ticket_create_without_request_uses_current_turn_words() {
    let fx = fixture();
    let words = "单独开一个工单重新好好设计实现下吧";
    let model = Arc::new(ScriptedModel::new(vec![
        tool_turn(
            "",
            "c1",
            BOT_TICKET_CREATE,
            json!({
                "title": "结论短格式与可点选项",
                "brief": "设计并实现结论短格式 + 可点选项卡片",
                "doneMeans": "选项可点且点击即授权",
                "project": "nia",
            }),
        ),
        reply("NIA-1 已排队。"),
    ]));
    let outcome = fx
        .frontdesk
        .run_turn(
            model,
            NativeTurnInput::user("turn_short", "msg_short", words),
            None,
        )
        .await
        .unwrap();
    assert!(!outcome.tool_calls[0].is_error, "{}", outcome.tool_calls[0].output);
    let tickets = fx.core.bot.store().tickets(&fx.bot.id, None).unwrap();
    assert_eq!(tickets.len(), 1);
    assert_eq!(tickets[0].request, words);
    assert_eq!(tickets[0].brief, "设计并实现结论短格式 + 可点选项卡片");
}

#[tokio::test]
async fn one_message_opens_each_quoted_request_separately() {
    let fx = fixture();
    let words = "1、修一下导出失败，别提交；2、把导出按钮改名";
    let model = Arc::new(ScriptedModel::new(vec![
        tool_turn(
            "",
            "c1",
            BOT_TICKET_CREATE,
            json!({"title":"修导出","request":"1、修一下导出失败，别提交","project":"nia"}),
        ),
        tool_turn(
            "",
            "c2",
            BOT_TICKET_CREATE,
            json!({"title":"改按钮","request":"2、把导出按钮改名","project":"nia"}),
        ),
        reply("两张 Issue 已排队。"),
    ]));
    let outcome = fx
        .frontdesk
        .run_turn(
            model,
            NativeTurnInput::user("turn_two", "msg_two", words),
            None,
        )
        .await
        .unwrap();
    assert_eq!(outcome.tool_calls.len(), 2);
    for call in &outcome.tool_calls {
        assert!(!call.is_error, "{}", call.output);
        assert!(!call.output.contains("\"reused\":true"), "{}", call.output);
    }
    let tickets = fx.core.bot.store().tickets(&fx.bot.id, None).unwrap();
    assert_eq!(tickets.len(), 2);
    let mut requests: Vec<&str> = tickets.iter().map(|ticket| ticket.request.as_str()).collect();
    requests.sort_unstable();
    assert_eq!(requests, vec!["1、修一下导出失败，别提交", "2、把导出按钮改名"]);

    // Retrying one quote on the same message returns that quote's ticket.
    let retry = Arc::new(ScriptedModel::new(vec![
        tool_turn(
            "",
            "c3",
            BOT_TICKET_CREATE,
            json!({"title":"修导出","request":"1、修一下导出失败，别提交","project":"nia"}),
        ),
        reply("沿用第一张 Issue。"),
    ]));
    let second = fx
        .frontdesk
        .run_turn(
            retry,
            NativeTurnInput::user("turn_retry", "msg_two", words),
            None,
        )
        .await
        .unwrap();
    assert!(
        second.tool_calls[0].output.contains("\"reused\":true"),
        "{}",
        second.tool_calls[0].output
    );
    assert_eq!(
        fx.core.bot.store().tickets(&fx.bot.id, None).unwrap().len(),
        2
    );
}

#[tokio::test]
async fn notice_turn_cannot_dispatch_and_memory_tools_work() {
    let fx = fixture();
    let model = Arc::new(ScriptedModel::new(vec![
        tool_turn(
            "",
            "n1",
            BOT_TICKET_CREATE,
            json!({"title":"x","request":"修一下导出失败，别提交","project":"nia"}),
        ),
        reply("（通知回合不能派单）"),
    ]));
    let outcome = fx
        .frontdesk
        .run_turn(
            model.clone(),
            NativeTurnInput::notice("turn_n", "notice-1", "NIA-1 已完成"),
            None,
        )
        .await
        .unwrap();
    assert!(outcome.tool_calls[0].is_error);
    assert!(outcome.tool_calls[0].output.contains("没有用户原话授权"));
    assert!(fx.core.bot.store().tickets(&fx.bot.id, None).unwrap().is_empty());
    let user_text = model.requests()[0].messages.last().unwrap().text();
    assert!(user_text.contains("本轮缺少用户原话，不能派单"));

    let model = Arc::new(ScriptedModel::new(vec![
        tool_turn(
            "",
            "m1",
            BOT_MEMORY_REMEMBER,
            json!({"text":"发布前不要改版本号"}),
        ),
        tool_turn(
            "",
            "m2",
            BOT_MEMORY_SEARCH,
            json!({"query":"不要改版本号"}),
        ),
        reply("记住了。"),
    ]));
    let outcome = fx
        .frontdesk
        .run_turn(
            model,
            NativeTurnInput::user("turn_m", "msg_m", "记住：发布前不要改版本号"),
            None,
        )
        .await
        .unwrap();
    assert!(!outcome.tool_calls[0].is_error);
    assert_eq!(outcome.tool_calls[0].receipt.as_deref(), Some("已记住"));
    assert!(outcome.tool_calls[1].output.contains("不要改版本号"));
    let memory = fx.frontdesk.files().read_memory().unwrap();
    assert!(memory.iter().any(|line| line.text == "发布前不要改版本号"));
}

async fn create_one_ticket(fx: &Fixture) {
    let model = Arc::new(ScriptedModel::new(vec![
        tool_turn(
            "",
            "c_open",
            BOT_TICKET_CREATE,
            json!({"title":"修导出失败","request":"修一下导出失败，别提交","project":"nia"}),
        ),
        reply("NIA-1 已排队。"),
    ]));
    fx.frontdesk
        .run_turn(
            model,
            NativeTurnInput::user("turn_open", "msg_open", "修一下导出失败，别提交"),
            None,
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn notice_turn_moves_a_waiting_issue_to_done_with_result() {
    let fx = fixture();
    create_one_ticket(&fx).await;
    let store = fx.core.bot.store();
    store
        .set_ticket_status("NIA-1", nia_proto::bot::TicketStatus::Running, None, "bot")
        .unwrap();
    let need = nia_proto::bot::Need {
        kind: nia_proto::bot::NeedKind::Input,
        note: "等人确认结果".into(),
        ..Default::default()
    };
    store
        .set_ticket_status("NIA-1", nia_proto::bot::TicketStatus::Waiting, Some(need), "worker")
        .unwrap();

    // 通知/回报轮次没有用户原话：Bot 仍可关闭 waiting 单并附结果证据。
    let model = Arc::new(ScriptedModel::new(vec![
        tool_turn(
            "",
            "u_done",
            BOT_TICKET_UPDATE,
            json!({
                "ticketId": "NIA-1",
                "status": "done",
                "result": { "summary": "核对结果后完成", "checks": ["cargo test -p nia-bot: passed"] }
            }),
        ),
        reply("NIA-1 已完成。"),
    ]));
    let outcome = fx
        .frontdesk
        .run_turn(
            model,
            NativeTurnInput::notice("turn_n1", "notice-1", "NIA-1 回报：已合并"),
            None,
        )
        .await
        .unwrap();
    assert!(
        !outcome.tool_calls[0].is_error,
        "{}",
        outcome.tool_calls[0].output
    );
    let closed = store.ticket("NIA-1").unwrap().unwrap();
    assert_eq!(closed.status, nia_proto::bot::TicketStatus::Done);
    assert_eq!(closed.result.as_ref().unwrap().summary, "核对结果后完成");
    assert!(closed.closed_at.is_some());

}

#[tokio::test]
async fn verified_ticket_closes_by_manual_confirmation_with_full_user_words() {
    let fx = fixture();
    let model = Arc::new(ScriptedModel::new(vec![
        tool_turn(
            "",
            "c_open",
            BOT_TICKET_CREATE,
            json!({
                "title": "交付核验 PR",
                "request": "交付核验 PR",
                "doneMeans": "PR 已通过 CI",
                "project": "nia",
                "completionPolicy": "verified-pull-request",
            }),
        ),
        reply("NIA-1 已排队。"),
    ]));
    fx.frontdesk
        .run_turn(
            model,
            NativeTurnInput::user("turn_open", "msg_open", "交付核验 PR"),
            None,
        )
        .await
        .unwrap();
    let store = fx.core.bot.store();
    let ticket = store.ticket("NIA-1").unwrap().unwrap();
    assert_eq!(
        ticket.completion_policy,
        nia_proto::bot::TicketCompletionPolicy::VerifiedPullRequest
    );
    let duration = std::time::Duration::from_secs(90);
    let mut bot = fx.bot.clone();
    bot.paused = false;
    store.upsert_bot(&bot).unwrap();
    let lease = store.claim_ticket(&ticket.id, "fixture", "engine", duration).unwrap().unwrap();
    assert!(store.bind_dispatch_worker(&lease, "settled-worker", Some(&nia_proto::bot::WorktreeRef {
        path: "/worktrees/settled-worker".into(),
        branch: "nia/settled".into(),
    }), duration).unwrap());
    store.end_dispatch(&lease.attempt_key, nia_bot::DISPATCH_FINISHED).unwrap();
    store.upsert_bot(&fx.bot).unwrap();
    let running = store.ticket("NIA-1").unwrap().unwrap();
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

    // 无用户原话的回报轮次不能人工收口核验型工单。
    let model = Arc::new(ScriptedModel::new(vec![
        tool_turn(
            "",
            "u_notice",
            BOT_TICKET_UPDATE,
            json!({"ticketId": "NIA-1", "status": "done", "request": "标为 done"}),
        ),
        reply("不能。"),
    ]));
    let outcome = fx
        .frontdesk
        .run_turn(model, NativeTurnInput::notice("tn_1", "notice-1", "回报"), None)
        .await
        .unwrap();
    assert!(outcome.tool_calls[0].is_error);
    assert!(
        outcome.tool_calls[0].output.contains("人工完成"),
        "{}",
        outcome.tool_calls[0].output
    );
    assert_eq!(
        store.ticket("NIA-1").unwrap().unwrap().status,
        nia_proto::bot::TicketStatus::Waiting
    );

    // 截取片段也不算用户明确指示，必须是本轮完整原话。
    let words = "请把这张工单标为 done";
    let model = Arc::new(ScriptedModel::new(vec![
        tool_turn(
            "",
            "u_frag",
            BOT_TICKET_UPDATE,
            json!({"ticketId": "NIA-1", "status": "done", "request": "标为 done"}),
        ),
        reply("需要完整原话。"),
    ]));
    let outcome = fx
        .frontdesk
        .run_turn(model, NativeTurnInput::user("turn_frag", "msg_frag", words), None)
        .await
        .unwrap();
    assert!(outcome.tool_calls[0].is_error);
    assert!(
        outcome.tool_calls[0].output.contains("完整原话"),
        "{}",
        outcome.tool_calls[0].output
    );

    // 用户本轮完整原话授权后，工单置为 done 并合并现有 PR 证据，但标记为人工确认。
    let model = Arc::new(ScriptedModel::new(vec![
        tool_turn(
            "",
            "u_done",
            BOT_TICKET_UPDATE,
            json!({
                "ticketId": "NIA-1",
                "status": "done",
                "request": words,
                "result": {
                    "summary": "用户确认人工完成",
                    "changedFiles": ["crates/bot/src/completion.rs"]
                }
            }),
        ),
        reply("NIA-1 已人工确认完成。"),
    ]));
    let outcome = fx
        .frontdesk
        .run_turn(model, NativeTurnInput::user("turn_done", "msg_done", words), None)
        .await
        .unwrap();
    assert!(
        !outcome.tool_calls[0].is_error,
        "{}",
        outcome.tool_calls[0].output
    );
    let closed = store.ticket("NIA-1").unwrap().unwrap();
    assert_eq!(closed.status, nia_proto::bot::TicketStatus::Done);
    let result = closed.result.as_ref().unwrap();
    assert!(result.manual_confirmation);
    assert_eq!(result.user_instruction.as_deref(), Some(words));
    assert!(!result.ci_passed);
    assert!(!result.merged);
    assert_eq!(
        result.pull_request.as_deref(),
        Some("https://github.com/acme/nia/pull/12")
    );
    assert_eq!(result.changed_files, vec!["crates/bot/src/completion.rs".to_string()]);
    assert_eq!(result.summary, "用户确认人工完成");
}

#[tokio::test]
async fn notice_turn_update_keeps_closed_issues_and_quote_only_rules() {
    let fx = fixture();
    create_one_ticket(&fx).await;
    let store = fx.core.bot.store();
    store
        .set_ticket_status("NIA-1", nia_proto::bot::TicketStatus::Running, None, "bot")
        .unwrap();
    let need = nia_proto::bot::Need {
        kind: nia_proto::bot::NeedKind::Input,
        note: "等人确认结果".into(),
        ..Default::default()
    };
    store
        .set_ticket_status("NIA-1", nia_proto::bot::TicketStatus::Waiting, Some(need.clone()), "worker")
        .unwrap();

    // 缺 result 的 done 仍被拒绝，工单还在 waiting。
    let model = Arc::new(ScriptedModel::new(vec![
        tool_turn("", "u1", BOT_TICKET_UPDATE, json!({"ticketId":"NIA-1","status":"done"})),
        reply("缺证据。"),
    ]));
    let outcome = fx
        .frontdesk
        .run_turn(model, NativeTurnInput::notice("tn_a", "notice-a", "回报"), None)
        .await
        .unwrap();
    assert!(outcome.tool_calls[0].is_error);
    assert!(
        outcome.tool_calls[0].output.contains("needs a result"),
        "{}",
        outcome.tool_calls[0].output
    );
    assert_eq!(
        store.ticket("NIA-1").unwrap().unwrap().status,
        nia_proto::bot::TicketStatus::Waiting
    );

    // 无用户原话的轮次不能取消、不能代答。
    let model = Arc::new(ScriptedModel::new(vec![
        tool_turn("", "c1", BOT_TICKET_CANCEL, json!({"ticketId":"NIA-1","request":"回报"})),
        tool_turn("", "a1", BOT_TICKET_ANSWER, json!({"ticketId":"NIA-1","answer":"好","request":"回报"})),
        reply("不能。"),
    ]));
    let outcome = fx
        .frontdesk
        .run_turn(model, NativeTurnInput::notice("tn_b", "notice-b", "回报"), None)
        .await
        .unwrap();
    assert!(outcome.tool_calls[0].is_error);
    assert!(
        outcome.tool_calls[0].output.contains("没有用户原话授权"),
        "{}",
        outcome.tool_calls[0].output
    );
    assert!(outcome.tool_calls[1].is_error);
    assert_eq!(
        store.ticket("NIA-1").unwrap().unwrap().status,
        nia_proto::bot::TicketStatus::Waiting
    );

    // 关单后 Bot 仍可重新打开：done → running 重新接任务。
    let model = Arc::new(ScriptedModel::new(vec![
        tool_turn(
            "",
            "d1",
            BOT_TICKET_UPDATE,
            json!({"ticketId":"NIA-1","status":"done","result":{"summary":"确认完成"}}),
        ),
        tool_turn("", "d2", BOT_TICKET_UPDATE, json!({"ticketId":"NIA-1","status":"running"})),
        reply("已完成，且可重开为进行中。"),
    ]));
    let outcome = fx
        .frontdesk
        .run_turn(model, NativeTurnInput::notice("tn_c", "notice-c", "回报"), None)
        .await
        .unwrap();
    assert!(!outcome.tool_calls[0].is_error, "{}", outcome.tool_calls[0].output);
    assert!(!outcome.tool_calls[1].is_error, "{}", outcome.tool_calls[1].output);
    assert_eq!(
        store.ticket("NIA-1").unwrap().unwrap().status,
        nia_proto::bot::TicketStatus::Running
    );
}

#[tokio::test]
async fn waiting_ticket_accepts_steer_from_a_user_turn_and_resumes() {
    let fx = fixture();
    create_one_ticket(&fx).await;
    create_chat(&fx.core, "chat-worker-10").await;
    let store = fx.core.bot.store();
    store
        .set_ticket_status("NIA-1", nia_proto::bot::TicketStatus::Running, None, "bot")
        .unwrap();
    store
        .set_ticket_dispatch("NIA-1", "chat-worker-10", None, 1)
        .unwrap();
    let need = nia_proto::bot::Need {
        kind: nia_proto::bot::NeedKind::Review,
        note: "PR 已创建，等待审核合入".into(),
        ..Default::default()
    };
    store
        .set_ticket_status("NIA-1", nia_proto::bot::TicketStatus::Waiting, Some(need), "worker")
        .unwrap();

    let words = "审核通过，继续合并";
    let instruction = "用户已通过审核，请继续合并 PR 并回填结果。";
    let model = Arc::new(ScriptedModel::new(vec![
        tool_turn(
            "",
            "s_wait",
            BOT_TICKET_STEER,
            json!({"ticketId":"NIA-1","request": words, "text": instruction}),
        ),
        reply("已转告 worker 继续。"),
    ]));
    let outcome = fx
        .frontdesk
        .run_turn(
            model,
            NativeTurnInput::user("turn_steer_wait", "msg_steer_wait", words),
            None,
        )
        .await
        .unwrap();
    assert!(!outcome.tool_calls[0].is_error, "{}", outcome.tool_calls[0].output);
    assert!(
        outcome.tool_calls[0].output.contains("chat-worker-10"),
        "{}",
        outcome.tool_calls[0].output
    );
    let resumed = store.ticket("NIA-1").unwrap().unwrap();
    assert_eq!(resumed.status, nia_proto::bot::TicketStatus::Running);
    assert!(resumed.need.is_none(), "{resumed:?}");
    let waiting = fx.core.doc_host.waiting_messages("chat-worker-10").unwrap();
    assert_eq!(waiting.len(), 1);
    let (sender, body) = nia_proto::agent_messages::agent_message_sender(&waiting[0].prompt)
        .expect("the steer carries the Bot's routing header");
    assert_eq!(sender.chat_id, "home");
    assert_eq!(
        body,
        nia_proto::agent_messages::bot_steer_message(instruction, words)
    );
}

#[tokio::test]
async fn a_short_ok_reply_steer_is_not_sent_as_a_user_message() {
    let fx = fixture();
    create_one_ticket(&fx).await;
    create_chat(&fx.core, "chat-worker-ok").await;
    let store = fx.core.bot.store();
    store
        .set_ticket_status("NIA-1", nia_proto::bot::TicketStatus::Running, None, "bot")
        .unwrap();
    store
        .set_ticket_dispatch("NIA-1", "chat-worker-ok", None, 1)
        .unwrap();

    let instruction =
        "用户已确认合并 PR #212（NIA-71）。请直接用 gh 合并，合并后回填结果并把工单置为 done。";
    let model = Arc::new(ScriptedModel::new(vec![
        tool_turn(
            "",
            "s_ok",
            BOT_TICKET_STEER,
            json!({"ticketId":"NIA-1","request":"ok","text": instruction}),
        ),
        reply("已转告 worker 合并。"),
    ]));
    let outcome = fx
        .frontdesk
        .run_turn(
            model,
            NativeTurnInput::user("turn_steer_ok", "msg_steer_ok", "ok"),
            None,
        )
        .await
        .unwrap();
    assert!(!outcome.tool_calls[0].is_error, "{}", outcome.tool_calls[0].output);

    let waiting = fx.core.doc_host.waiting_messages("chat-worker-ok").unwrap();
    assert_eq!(
        waiting.len(),
        1,
        "the short reply is not delivered as a message of its own: {waiting:?}"
    );
    let prompt = &waiting[0].prompt;
    let (sender, body) = nia_proto::agent_messages::agent_message_sender(prompt)
        .expect("the steer carries the Bot's routing header");
    assert_eq!(sender.chat_id, "home");
    assert_eq!(body, nia_proto::agent_messages::bot_steer_message(instruction, "ok"));
    assert!(body.starts_with(instruction), "{body}");
    assert!(body.contains("[用户原话]"), "{body}");
    assert!(body.ends_with("\nok"), "{body}");
    assert_ne!(body, "ok");
}

#[tokio::test]
async fn a_steer_on_a_user_turn_requires_the_request_quote() {
    let fx = fixture();
    create_one_ticket(&fx).await;
    create_chat(&fx.core, "chat-worker-quote").await;
    let store = fx.core.bot.store();
    store
        .set_ticket_status("NIA-1", nia_proto::bot::TicketStatus::Running, None, "bot")
        .unwrap();
    store
        .set_ticket_dispatch("NIA-1", "chat-worker-quote", None, 1)
        .unwrap();

    let model = Arc::new(ScriptedModel::new(vec![
        tool_turn(
            "",
            "s_no_quote",
            BOT_TICKET_STEER,
            json!({"ticketId":"NIA-1","text":"用户已确认合并，请合并 PR。"}),
        ),
        tool_turn(
            "",
            "s_wrong_quote",
            BOT_TICKET_STEER,
            json!({"ticketId":"NIA-1","request":"好的","text":"用户已确认合并，请合并 PR。"}),
        ),
        reply("已转告 worker。"),
    ]));
    let outcome = fx
        .frontdesk
        .run_turn(
            model,
            NativeTurnInput::user("turn_steer_quote", "msg_steer_quote", "ok"),
            None,
        )
        .await
        .unwrap();
    for call in &outcome.tool_calls {
        assert!(call.is_error, "{}", call.output);
        assert!(call.output.contains("request 必须逐字引用本轮用户原话"), "{}", call.output);
    }
    assert!(fx.core.doc_host.waiting_messages("chat-worker-quote").unwrap().is_empty());
}

#[tokio::test]
async fn ticket_and_steer_carry_user_turn_attachment_paths() {
    let fx = fixture();
    // 主会话用户消息带图片附件：doc_host 会把本地路径拼成 trailer。
    let image = "/tmp/nia-uploads/abc12345-shot.png";
    let words = format!(
        "看下这张图，把右上角按钮删掉\n\nAttached images (local files — open them to view):\n- {image}"
    );
    let model = Arc::new(ScriptedModel::new(vec![
        tool_turn(
            "",
            "c_attach",
            BOT_TICKET_CREATE,
            json!({
                "title": "按图删按钮",
                "request": "看下这张图，把右上角按钮删掉",
                "project": "nia"
            }),
        ),
        reply("NIA-1 已排队。"),
    ]));
    let outcome = fx
        .frontdesk
        .run_turn(
            model,
            NativeTurnInput::user("turn_attach", "msg_attach", words),
            None,
        )
        .await
        .unwrap();
    assert!(!outcome.tool_calls[0].is_error, "{}", outcome.tool_calls[0].output);
    let ticket = fx.core.bot.store().ticket("NIA-1").unwrap().unwrap();
    assert!(ticket.request.starts_with("看下这张图，把右上角按钮删掉"), "{}", ticket.request);
    assert!(
        ticket.request.contains("Attached images (local files — open them to view):"),
        "ticket carries the attachment trailer: {}",
        ticket.request
    );
    assert!(ticket.request.contains(image), "ticket carries the local path: {}", ticket.request);
    // Worker 收到的派发文本和附件列表都能解析出同一个本地文件。
    let packet = nia_engine::bot::prompt::dispatch_packet(
        &fx.bot,
        &ticket,
        &nia_bot::BotFiles::new(fx.core.bot.folder(&fx.bot.folder)),
        "/tmp/wt",
        "nia/NIA-1",
    );
    assert!(packet.contains(image), "{packet}");
    assert_eq!(
        nia_engine::bot::prompt::ticket_attachments(&ticket),
        vec![image.to_string()]
    );

    // worker 跑起来后，用户带新图 steer：worker 收到的指令同样带新图路径。
    create_chat(&fx.core, "chat-worker-attach").await;
    let store = fx.core.bot.store();
    store
        .set_ticket_status("NIA-1", nia_proto::bot::TicketStatus::Running, None, "bot")
        .unwrap();
    store
        .set_ticket_dispatch("NIA-1", "chat-worker-attach", None, 1)
        .unwrap();
    let new_image = "/tmp/nia-uploads/def67890-marked.png";
    let steer_words = format!(
        "换成这张标注图再改\n\nAttached images (local files — open them to view):\n- {new_image}"
    );
    let model = Arc::new(ScriptedModel::new(vec![
        tool_turn(
            "",
            "s_attach",
            BOT_TICKET_STEER,
            json!({"ticketId":"NIA-1","request":"换成这张标注图再改","text":"换成这张标注图再改"}),
        ),
        reply("已转告 worker。"),
    ]));
    let outcome = fx
        .frontdesk
        .run_turn(
            model,
            NativeTurnInput::user("turn_steer_attach", "msg_steer_attach", steer_words),
            None,
        )
        .await
        .unwrap();
    assert!(!outcome.tool_calls[0].is_error, "{}", outcome.tool_calls[0].output);
    let waiting = fx.core.doc_host.waiting_messages("chat-worker-attach").unwrap();
    assert_eq!(waiting.len(), 1);
    let (sender, body) = nia_proto::agent_messages::agent_message_sender(&waiting[0].prompt)
        .expect("the steer carries the Bot's routing header");
    assert_eq!(sender.chat_id, "home");
    assert!(body.contains("换成这张标注图再改"), "{body}");
    assert!(body.contains(new_image), "{body}");
    assert!(body.contains("[用户原话]"), "{body}");
}

#[tokio::test]
async fn notice_turn_steers_its_running_worker_without_user_words() {
    let fx = fixture();
    create_one_ticket(&fx).await;
    create_chat(&fx.core, "chat-worker-9").await;
    let store = fx.core.bot.store();
    store
        .set_ticket_status("NIA-1", nia_proto::bot::TicketStatus::Running, None, "bot")
        .unwrap();
    store
        .set_ticket_dispatch("NIA-1", "chat-worker-9", None, 1)
        .unwrap();

    let model = Arc::new(ScriptedModel::new(vec![
        tool_turn(
            "",
            "s1",
            BOT_TICKET_STEER,
            json!({"ticketId":"NIA-1","text":"先跑测试再改"}),
        ),
        reply("已转告 worker。"),
    ]));
    let outcome = fx
        .frontdesk
        .run_turn(
            model,
            NativeTurnInput::notice("tn_s", "notice-s", "worker 报告进度"),
            None,
        )
        .await
        .unwrap();
    assert!(!outcome.tool_calls[0].is_error, "{}", outcome.tool_calls[0].output);
    assert!(outcome.tool_calls[0].output.contains("chat-worker-9"), "{}", outcome.tool_calls[0].output);
    let waiting = fx.core.doc_host.waiting_messages("chat-worker-9").unwrap();
    assert_eq!(waiting.len(), 1);
    let (sender, body) = nia_proto::agent_messages::agent_message_sender(&waiting[0].prompt)
        .expect("the steer carries the Bot's routing header");
    assert_eq!(sender.chat_id, "home");
    assert_eq!(body, "先跑测试再改");
}

#[tokio::test]
async fn history_search_finds_earlier_turns_and_tickets() {
    let fx = fixture();
    let model = Arc::new(ScriptedModel::new(vec![
        tool_turn(
            "我来开单。",
            "call_h",
            BOT_TICKET_CREATE,
            json!({"title":"排查导出失败","request":"排查一下导出失败的问题，别提交","project":"nia"}),
        ),
        reply("NIA-1 已排队。"),
    ]));
    fx.frontdesk
        .run_turn(
            model,
            NativeTurnInput::user("turn_h", "msg_h", "排查一下导出失败的问题，别提交"),
            None,
        )
        .await
        .unwrap();
    let model = Arc::new(ScriptedModel::new(vec![
        tool_turn("", "hs", BOT_HISTORY_SEARCH, json!({"query":"导出失败"})),
        reply("找到了。"),
    ]));
    let outcome = fx
        .frontdesk
        .run_turn(
            model,
            NativeTurnInput::user("turn_h2", "msg_h2", "之前那个导出失败怎么样了"),
            None,
        )
        .await
        .unwrap();
    let output = &outcome.tool_calls[0].output;
    assert!(output.contains("NIA-1"), "{output}");
    assert!(output.contains("turns"), "{output}");
}

#[tokio::test]
async fn max_rounds_comes_from_bot_runtime() {
    let mut fx = fixture();
    fx.bot.policy.runtime.frontdesk = Some(FrontDeskRuntime::Native {
        provider: nia_proto::bot::NativeProvider::Anthropic,
        model: "claude-fast".into(),
        base_url: None,
        reasoning: None,
        credential: None,
        max_rounds: 3,
    });
    let frontdesk = NativeFrontDesk::new(deps(&fx.core), fx.bot.clone());
    assert_eq!(frontdesk.max_rounds(), 3);
    let _ = &fx.frontdesk;
}


// ---------------------------------------------------------------------------
// 真实会话接线：doc_host 收件队列 → 工厂 → 凭据/模型 → 原生前台 → 流式聊天文档
// ---------------------------------------------------------------------------

async fn wait_for<F>(mut predicate: F, what: &str)
where
    F: FnMut() -> bool,
{
    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    while !predicate() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn create_chat(core: &EngineCore, chat_id: &str) {
    let client = nia_rpc::memory_client(core.rpc_service());
    client
        .call(
            nia_rpc::methods::MUTATE,
            json!({
                "op": "createChat",
                "chatId": chat_id,
                "deviceId": core.device_id,
            }),
        )
        .await
        .expect("createChat");
    core.workspace
        .rename_chat(chat_id, "预标题")
        .expect("rename chat");
}

fn make_native_bot(
    core: &EngineCore,
    chat_id: &str,
    model_name: &str,
    base_url: Option<String>,
    credential: Option<String>,
    provider: NativeProvider,
) -> Bot {
    let mut bot = Bot {
        id: "bot_native_session".into(),
        name: "管家".into(),
        folder: "butler_session".into(),
        harness: ProtoHarnessId::Mock,
        model: None,
        home_chat_id: Some(chat_id.into()),
        policy: BotPolicy::default(),
        projects: vec![ProjectBinding {
            space_id: "space_nia".into(),
            alias: "nia".into(),
            base_branch: "main".into(),
            checkout: nia_proto::bot::CheckoutMode::Worktree,
            instructions: "测试用 npm test".into(),
        }],
        paused: true,
        avatar: None,
        device_id: None,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
    };
    bot.policy.runtime.frontdesk = Some(FrontDeskRuntime::Native {
        provider,
        model: model_name.into(),
        base_url,
        reasoning: None,
        credential,
        max_rounds: 4,
    });
    core.bot.store().upsert_bot(&bot).unwrap();
    let files = nia_bot::BotFiles::new(core.bot.folder(&bot.folder));
    files.create("管家").unwrap();
    files.write_soul("# 管家\n先开单再动手。").unwrap();
    bot
}

fn entries(core: &EngineCore, chat_id: &str) -> Vec<SessionMessageEntry> {
    core.doc_host
        .open(chat_id)
        .ok()
        .and_then(|handle| handle.doc().read_entries().ok())
        .unwrap_or_default()
}

fn assistant_text(entries: &[SessionMessageEntry]) -> String {
    entries
        .iter()
        .filter(|entry| entry.role == MessageRole::Assistant)
        .flat_map(|entry| entry.parts.iter())
        .filter_map(|part| match part {
            MessagePart::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("")
}

fn user_texts(entries: &[SessionMessageEntry]) -> Vec<String> {
    entries
        .iter()
        .filter(|entry| entry.role == MessageRole::User)
        .map(|entry| {
            entry
                .parts
                .iter()
                .filter_map(|part| match part {
                    MessagePart::Text { text, .. } => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("")
        })
        .collect()
}

fn idle(core: &EngineCore, chat_id: &str) -> bool {
    core.sessions
        .session_status(chat_id)
        .is_some_and(|session| session.status == SessionStatus::Idle)
}

// ----- 一个本地假 Anthropic 端点：按脚本回 429 / SSE，并记录收到的请求 -----

struct MockReply {
    status: u16,
    reason: &'static str,
    content_type: &'static str,
    body: String,
}

struct MockServer {
    base_url: String,
    requests: Arc<std::sync::Mutex<Vec<String>>>,
}

fn mock_server(replies: Vec<MockReply>) -> MockServer {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured = requests.clone();
    std::thread::spawn(move || {
        for reply in replies {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let request = read_http_request(&mut stream);
            captured.lock().unwrap().push(request);
            let response = format!(
                "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                reply.status,
                reply.reason,
                reply.content_type,
                reply.body.len(),
                reply.body
            );
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
        }
    });
    MockServer {
        base_url: format!("http://{addr}"),
        requests,
    }
}

fn read_http_request(stream: &mut std::net::TcpStream) -> String {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        match stream.read(&mut chunk) {
            Ok(0) => return String::from_utf8_lossy(&buf).into_owned(),
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break pos + 4;
                }
            }
            Err(_) => return String::from_utf8_lossy(&buf).into_owned(),
        }
    };
    let headers = String::from_utf8_lossy(&buf[..header_end]).to_lowercase();
    let content_length: usize = headers
        .lines()
        .find_map(|line| {
            line.strip_prefix("content-length:")
                .and_then(|value| value.trim().parse().ok())
        })
        .unwrap_or(0);
    while buf.len() < header_end + content_length {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(_) => break,
        }
    }
    String::from_utf8_lossy(&buf).into_owned()
}

fn sse(events: &[serde_json::Value]) -> String {
    events
        .iter()
        .map(|event| format!("data: {event}\n\n"))
        .collect()
}

fn rate_limited() -> MockReply {
    MockReply {
        status: 429,
        reason: "Too Many Requests",
        content_type: "application/json",
        body: r#"{"type":"error","error":{"type":"rate_limit_error","message":"slow down"}}"#
            .into(),
    }
}

fn tool_use_reply() -> MockReply {
    let body = sse(&[
        json!({"type":"message_start","message":{"usage":{"input_tokens":201,"output_tokens":1,"cache_read_input_tokens":50,"cache_creation_input_tokens":80}}}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"我来开单。"}}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"toolu_1","name":"bot_ticket_create","input":{}}}),
        json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"title\":\"修导出失败\",\"request\":\"修一下导出失败，别提交\",\"project\":\"nia\"}"}}),
        json!({"type":"content_block_stop","index":1}),
        json!({"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":20}}),
        json!({"type":"message_stop"}),
    ]);
    MockReply {
        status: 200,
        reason: "OK",
        content_type: "text/event-stream",
        body,
    }
}

/// 前台模型在每次请求前先对一遍供应商的在线模型目录（`GET /v1/models`）。
fn models_catalog_reply() -> MockReply {
    MockReply {
        status: 200,
        reason: "OK",
        content_type: "application/json",
        body: json!({"data":[{"id":"claude-native-test"}],"has_more":false}).to_string(),
    }
}

/// tool_use 的参数 JSON 写到一半就撞上 max_tokens：与线上那起
/// 「input is not JSON: EOF while parsing a string」是同一种流。
fn truncated_tool_use_reply() -> MockReply {
    let body = sse(&[
        json!({"type":"message_start","message":{"usage":{"input_tokens":230,"output_tokens":1}}}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"toolu_cut","name":"bot_ticket_create","input":{}}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"title\":\"修导出失败\",\"brief\":\"写到一半"}}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"message_delta","delta":{"stop_reason":"max_tokens"},"usage":{"output_tokens":2048}}),
        json!({"type":"message_stop"}),
    ]);
    MockReply {
        status: 200,
        reason: "OK",
        content_type: "text/event-stream",
        body,
    }
}

fn plain_reply(text: &str) -> MockReply {
    let body = sse(&[
        json!({"type":"message_start","message":{"usage":{"input_tokens":230,"output_tokens":1}}}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":text}}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":30}}),
        json!({"type":"message_stop"}),
    ]);
    MockReply {
        status: 200,
        reason: "OK",
        content_type: "text/event-stream",
        body,
    }
}

fn final_reply() -> MockReply {
    let body = sse(&[
        json!({"type":"message_start","message":{"usage":{"input_tokens":230,"output_tokens":1}}}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"NIA-1 已排队，我会保留改动，不提交。"}}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":30}}),
        json!({"type":"message_stop"}),
    ]);
    MockReply {
        status: 200,
        reason: "OK",
        content_type: "text/event-stream",
        body,
    }
}

/// 最后的确定性检查：凭据 0600 存储、槽位解析、模型构造与缺配置报错。
#[tokio::test]
async fn credential_slot_is_private_and_model_factory_validates_config() {
    let dir = tempfile::tempdir().unwrap();
    let core = open(dir.path());
    let chat = "chat_cred";
    create_chat(&core, chat).await;

    let bot = make_native_bot(
        &core,
        chat,
        "claude-native-test",
        Some("http://127.0.0.1:9".into()),
        Some("native_slot_private".into()),
        NativeProvider::Anthropic,
    );
    save_credential(&core.bot, "native_slot_private", "sk-private-123").unwrap();
    let path = credential_store_path(&core.bot);
    assert!(path.starts_with(core.bot.root().parent().unwrap()));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "credential file must stay private");
    }
    assert_eq!(
        load_credential(&core.bot, "native_slot_private").as_deref(),
        Some("sk-private-123")
    );
    assert_eq!(
        resolve_credential(
            &core.bot,
            Some("native_slot_private"),
            NativeProvider::Anthropic,
        )
        .as_deref(),
        Some("sk-private-123")
    );
    // Bot 配置里只有槽位名，没有密钥本身。
    let serialized = serde_json::to_string(&bot.policy).unwrap();
    assert!(serialized.contains("native_slot_private"));
    assert!(!serialized.contains("sk-private-123"));

    let model = model_for_bot(&bot, &core.bot).expect("anthropic model builds");
    assert_eq!(model.name(), "claude-native-test");

    // OpenAI 兼容端点缺 baseUrl：明确报配置错误，不会悄悄发请求。
    let compat = make_native_bot(
        &core,
        chat,
        "qwen-local",
        None,
        None,
        NativeProvider::OpenAiCompat,
    );
    let error = model_for_bot(&compat, &core.bot)
        .err()
        .expect("missing baseUrl must error");
    assert!(error.contains("baseUrl"), "{error}");

    // 本地模型端点无需密钥也能构造。
    let local_bot = make_native_bot(
        &core,
        chat,
        "qwen-local",
        Some("http://127.0.0.1:9/v1".into()),
        None,
        NativeProvider::Local,
    );
    let local = model_for_bot(&local_bot, &core.bot).expect("local model builds");
    assert_eq!(local.name(), "qwen-local");
}

/// 真实会话全链路：排队消息 → 原生工厂 → 0600 凭据槽 → Anthropic SSE 模型
/// （429 退避重试）→ 工具派单写账本 → 流式写聊天文档 → 回到空闲。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_frontdesk_drives_real_chat_session_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let core = open(dir.path());
    core.sessions.set_no_ipc_port();
    let chat = "chat_native_e2e";
    create_chat(&core, chat).await;
    let server = mock_server(vec![rate_limited(), tool_use_reply(), final_reply()]);
    let bot = make_native_bot(
        &core,
        chat,
        "claude-native-test",
        Some(server.base_url.clone()),
        Some("native_slot_e2e".into()),
        NativeProvider::Anthropic,
    );
    save_credential(&core.bot, "native_slot_e2e", "sk-e2e-secret").unwrap();

    core.doc_host
        .queue_message(chat, "修一下导出失败，别提交", Vec::new())
        .expect("queue message");

    wait_for(
        || {
            entries(&core, chat)
                .iter()
                .any(|entry| entry.role == MessageRole::Assistant)
                && assistant_text(&entries(&core, chat)).contains("NIA-1 已排队")
        },
        "assistant reply streamed into the chat doc",
    )
    .await;
    wait_for(|| idle(&core, chat), "session to settle Idle").await;

    // 模型侧：429 重试了一次，第二次返回 tool_use，第三次拿 tool_result 后收尾。
    let requests = server.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 3, "429 retry + tool round + final reply");
    let first = requests[0].to_lowercase();
    assert!(first.contains("x-api-key: sk-e2e-secret"), "{first}");
    assert!(
        requests[0].contains("claude-native-test"),
        "{}",
        requests[0]
    );
    assert!(
        requests[0].contains("修一下导出失败，别提交"),
        "user text reaches the model"
    );
    assert!(requests[2].contains("tool_result"), "{}", requests[2]);
    assert!(
        requests[2].contains("NIA-1"),
        "ticket receipt feeds back to the model: {}",
        requests[2]
    );

    // 账本：Issue 通过真实派单工具落库。
    let tickets = core.bot.store().tickets(&bot.id, None).unwrap();
    assert_eq!(tickets.len(), 1);
    assert_eq!(tickets[0].title, "修导出失败");
    assert_eq!(tickets[0].request, "修一下导出失败，别提交");
    assert_eq!(tickets[0].project.alias, "nia");

    // 聊天文档：用户消息、工具 chip（已解析且无错）、最终正文。
    let rows = entries(&core, chat);
    assert_eq!(user_texts(&rows), vec!["修一下导出失败，别提交".to_owned()]);
    let tool_parts: Vec<_> = rows
        .iter()
        .filter(|entry| entry.role == MessageRole::Assistant)
        .flat_map(|entry| entry.parts.iter())
        .filter_map(|part| match part {
            MessagePart::Tool {
                call,
                is_error,
                resolved,
                output,
                ..
            } => Some((call.clone(), *is_error, *resolved, output.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(tool_parts.len(), 1, "one tool chip in the doc");
    assert!(
        matches!(
            &tool_parts[0].0,
            ProtoToolCall::Mcp { server, tool, .. }
                if server == "bot" && tool == "bot_ticket_create"
        ),
        "{:?}",
        tool_parts[0].0
    );
    assert!(!tool_parts[0].1, "dispatch tool succeeded");
    assert!(tool_parts[0].2, "tool result resolved the chip");
    // 聊天文档里的 MCP chip 只留名字（见 crates/doc/src/parts.rs 的 ToolResult 折叠），
    // 开单回执走模型上下文与轮次账本，不进文档。
    assert!(tool_parts[0].3.is_none(), "MCP outputs stay out of the doc");
    let reply_text = assistant_text(&rows);
    assert!(reply_text.contains("我来开单"), "{reply_text}");
    assert!(
        reply_text.contains("NIA-1 已排队，我会保留改动，不提交。"),
        "{reply_text}"
    );

    // 原生前台这一轮也写进了自己的对话日志，下一轮能接上历史。
    let log = TurnLog::new(&nia_bot::BotFiles::new(core.bot.folder(&bot.folder)));
    let turns = log.load();
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].message_id, turns[0].turn_id);

    core.shutdown().await;
}

/// 工具参数被截断：自动重试两次仍截断，就给出一次可恢复的提示 —— 不再是
/// 「input is not JSON: EOF」的协议错误，也不该在会话里显示两遍。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn truncated_tool_arguments_retry_then_fail_once_with_recoverable_error() {
    let dir = tempfile::tempdir().unwrap();
    let core = open(dir.path());
    core.sessions.set_no_ipc_port();
    let chat = "chat_native_truncated";
    create_chat(&core, chat).await;
    // 先对齐一次在线模型目录，随后是首次请求 + 两次自动重试。
    let server = mock_server(vec![
        models_catalog_reply(),
        truncated_tool_use_reply(),
        truncated_tool_use_reply(),
        truncated_tool_use_reply(),
    ]);
    let bot = make_native_bot(
        &core,
        chat,
        "claude-native-test",
        Some(server.base_url.clone()),
        Some("native_slot_cut".into()),
        NativeProvider::Anthropic,
    );
    save_credential(&core.bot, "native_slot_cut", "sk-cut-secret").unwrap();

    core.doc_host
        .queue_message(chat, "修一下导出失败，别提交", Vec::new())
        .expect("queue message");

    wait_for(
        || {
            entries(&core, chat).iter().any(|entry| {
                entry.role == MessageRole::Assistant
                    && entry
                        .parts
                        .iter()
                        .any(|part| matches!(part, MessagePart::Error { .. }))
            })
        },
        "recoverable error part",
    )
    .await;
    wait_for(
        || {
            core.sessions
                .session_status(chat)
                .is_some_and(|session| session.status != SessionStatus::Working)
        },
        "turn to settle",
    )
    .await;

    // 半截调用不能开单。
    let tickets = core.bot.store().tickets(&bot.id, None).unwrap();
    assert!(tickets.is_empty(), "{tickets:?}");

    let rows = entries(&core, chat);
    let errors: Vec<&str> = rows
        .iter()
        .flat_map(|entry| entry.parts.iter())
        .filter_map(|part| match part {
            MessagePart::Error { message, .. } => Some(message.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(errors.len(), 1, "同一条错误只显示一次: {}", chat_debug(&core, chat));
    assert!(errors[0].contains("bot_ticket_create"), "{}", errors[0]);
    assert!(errors[0].contains("截断"), "{}", errors[0]);
    assert!(!errors[0].contains("input is not JSON"), "{}", errors[0]);
    assert!(!errors[0].contains("model protocol error"), "{}", errors[0]);

    // 首次 + 两次自动重试，重试请求带上了纠偏提示。
    let requests = server.requests.lock().unwrap().clone();
    let turns: Vec<&String> = requests
        .iter()
        .filter(|request| request.starts_with("POST /v1/messages"))
        .collect();
    assert_eq!(turns.len(), 3, "{requests:?}");
    assert!(!turns[0].contains("系统纠偏"));
    assert!(turns[1].contains("系统纠偏"), "{}", turns[1]);
    assert!(turns[2].contains("系统纠偏"), "{}", turns[2]);

    core.shutdown().await;
}

// 用户带图片附件的主会话回合：上传落地后的本地路径进入请求，图片被转成
/// Anthropic 的 base64 image 内容块随用户消息发出，而不是只剩文件名占位。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_frontdesk_inlines_uploaded_image_attachment_for_the_model() {
    let dir = tempfile::tempdir().unwrap();
    let core = open(dir.path());
    core.sessions.set_no_ipc_port();
    let chat = "chat_native_image";
    create_chat(&core, chat).await;
    let server = mock_server(vec![plain_reply("看到了，是右上角的关闭按钮。")]);
    make_native_bot(
        &core,
        chat,
        "claude-native-test",
        Some(server.base_url.clone()),
        Some("native_slot_image".into()),
        NativeProvider::Anthropic,
    );
    save_credential(&core.bot, "native_slot_image", "sk-image-secret").unwrap();

    // 一张最小 PNG：魔数与扩展名都能识别为 image/png。
    let image_path = dir.path().join("8c82272e-1798300634946.png");
    let png: &[u8] = &[
        0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H',
        b'D', b'R',
    ];
    std::fs::write(&image_path, png).unwrap();
    let image_path = image_path.to_string_lossy().into_owned();

    core.doc_host
        .queue_message(chat, "这个入口能删吗？", vec![image_path.clone()])
        .expect("queue image message");

    wait_for(
        || assistant_text(&entries(&core, chat)).contains("右上角的关闭按钮"),
        "assistant reply streamed into the chat doc",
    )
    .await;
    wait_for(|| idle(&core, chat), "session to settle Idle").await;

    let requests = server.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 1, "one model round");
    let body = requests[0].to_lowercase();
    assert!(body.contains("\"type\":\"image\""), "image block sent: {}", requests[0]);
    assert!(
        requests[0].contains("\"type\":\"base64\"")
            && requests[0].contains("\"media_type\":\"image/png\""),
        "anthropic base64 image source: {}",
        requests[0]
    );
    // PNG 头 16 字节的 base64（iVBORw0KGgoAAAANSUhEUg）出现在 source.data 里。
    assert!(
        requests[0].contains("iVBORw0KGgoAAAANSUhEUg"),
        "encoded image bytes ride the request: {}",
        requests[0]
    );
    // 文本里的路径引用仍在，模型同时知道文件位置。
    assert!(requests[0].contains(&image_path), "path ref stays in text");
    assert!(requests[0].contains("这个入口能删吗？"));

    // 聊天文档里用户看到的仍是原话 + 附件路径文本，不出现 base64。
    let rows = entries(&core, chat);
    let shown = user_texts(&rows).join("\n");
    assert!(shown.contains("这个入口能删吗？"), "{shown}");
    assert!(!shown.contains("iVBORw0KGgo"), "base64 never lands in the doc");

    core.shutdown().await;
}

struct HangingModel {
    first: String,
}

#[async_trait]
impl ChatModel for HangingModel {
    async fn stream(&self, _request: ModelRequest) -> Result<ModelStream, ModelError> {
        let first = self.first.clone();
        let stream = futures::stream::once(async move { Ok(StreamEvent::TextDelta(first)) })
            .chain(futures::stream::pending::<Result<StreamEvent, ModelError>>());
        Ok(Box::pin(stream))
    }

    fn name(&self) -> &str {
        "hanging"
    }
}

fn install_test_factory(
    core: &EngineCore,
    calls: Arc<AtomicUsize>,
    make: impl Fn(usize) -> Arc<dyn ChatModel> + Send + Sync + 'static,
) {
    let deps = deps(core);
    let make = Arc::new(make);
    core.sessions
        .set_native_frontdesk_factory(Arc::new(move |bot, chat_id, message_id, harness_id| {
            let turn = calls.fetch_add(1, Ordering::SeqCst);
            let model = make(turn);
            Some(Arc::new(NativeHarness::new(
                deps.clone(),
                bot.clone(),
                model,
                harness_id,
                chat_id.to_owned(),
                message_id.to_owned(),
            )) as Arc<dyn Harness>)
        }));
}

/// Stop 取消进行中的原生轮次：文档里的流式条目变 aborted，且下一条消息能正常开新轮次。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_session_interrupt_aborts_turn_and_next_message_works() {
    let dir = tempfile::tempdir().unwrap();
    let core = open(dir.path());
    core.sessions.set_no_ipc_port();
    let chat = "chat_native_stop";
    create_chat(&core, chat).await;
    make_native_bot(&core, chat, "scripted", None, None, NativeProvider::Anthropic);
    let calls = Arc::new(AtomicUsize::new(0));
    install_test_factory(&core, calls.clone(), |turn| {
        if turn == 0 {
            Arc::new(HangingModel {
                first: "我先想一下…".into(),
            })
        } else {
            Arc::new(ScriptedModel::new(vec![reply("好的，继续。")]))
        }
    });

    core.doc_host
        .queue_message(chat, "帮我处理一下", Vec::new())
        .expect("queue first message");
    wait_for(
        || assistant_text(&entries(&core, chat)).contains("我先想一下…"),
        "partial text to stream before the stop",
    )
    .await;

    assert!(
        core.sessions.interrupt(chat).await.expect("interrupt"),
        "a live turn was stopped"
    );
    wait_for(
        || {
            entries(&core, chat).iter().any(|entry| {
                entry.role == MessageRole::Assistant && entry.status == Some(MessageStatus::Aborted)
            })
        },
        "streaming entry stamped Aborted",
    )
    .await;
    wait_for(|| idle(&core, chat), "session idle after stop").await;
    let stopped = assistant_text(&entries(&core, chat));
    assert!(stopped.contains("我先想一下…"), "{stopped}");
    assert!(!stopped.contains("好的，继续。"), "{stopped}");

    core.doc_host
        .queue_message(chat, "继续", Vec::new())
        .expect("queue second message");
    wait_for(
        || assistant_text(&entries(&core, chat)).contains("好的，继续。"),
        "next turn to complete",
    )
    .await;
    wait_for(|| idle(&core, chat), "session idle after second turn").await;
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    let rows = entries(&core, chat);
    assert_eq!(
        user_texts(&rows),
        vec!["帮我处理一下".to_owned(), "继续".to_owned()]
    );
    core.shutdown().await;
}

/// 主会话工具调用被校验拒绝（逐字引用不匹配）：会话流里出现一条可见的
/// 工具失败提示（哪个动作、真实原因、下一步），而不是只剩 Bot 的含糊一句。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_session_surfaces_tool_failure_notice_in_main_chat() {
    let dir = tempfile::tempdir().unwrap();
    let core = open(dir.path());
    core.sessions.set_no_ipc_port();
    let chat = "chat_native_tool_failure";
    create_chat(&core, chat).await;
    let bot = make_native_bot(&core, chat, "scripted", None, None, NativeProvider::Anthropic);
    let calls = Arc::new(AtomicUsize::new(0));
    install_test_factory(&core, calls.clone(), |_| {
        Arc::new(ScriptedModel::new(vec![
            tool_turn(
                "我来补充要求。",
                "steer_rejected",
                BOT_TICKET_STEER,
                json!({
                    "ticketId": "NIA-9",
                    "text": "先改一下",
                    "request": "把主会话工具调用失败做成工单",
                }),
            ),
            reply("抱歉，刚才那一下我没接住。"),
        ]))
    });

    core.doc_host
        .queue_message(chat, "开", Vec::new())
        .expect("queue message");
    wait_for(
        || {
            entries(&core, chat)
                .iter()
                .any(|entry| entry.id.starts_with("bot-tool-failure-"))
        },
        "tool failure notice appended to the chat doc",
    )
    .await;
    wait_for(|| idle(&core, chat), "session to settle Idle").await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // 校验拒绝：没有建出工单，Bot 的口头回复照旧。
    let tickets = core.bot.store().tickets("bot_native_session", None).unwrap();
    assert!(tickets.is_empty(), "rejected call must not create a ticket: {tickets:?}");
    let rows = entries(&core, chat);
    assert!(
        assistant_text(&rows).contains("抱歉，刚才那一下我没接住"),
        "{}",
        assistant_text(&rows)
    );

    // 会话流里多了一条独立的可见提示：动作 + 原因原文 + 下一步。
    let notices: Vec<&SessionMessageEntry> = rows
        .iter()
        .filter(|entry| entry.id.starts_with("bot-tool-failure-"))
        .collect();
    assert_eq!(notices.len(), 1, "{rows:?}");
    let notice = notices[0];
    assert_eq!(
        notice.role,
        MessageRole::Assistant,
        "the notice is its own assistant marker, never a user bubble"
    );
    let text = assistant_text(std::slice::from_ref(notice));
    assert!(
        text.starts_with("[工具调用失败] 给 NIA-9 的 worker 追加要求"),
        "{text}"
    );
    assert!(text.contains("原因：request 必须逐字引用本轮用户原话"), "{text}");
    assert!(text.contains("下一步："), "{text}");
    assert!(!text.contains("bot_ticket_steer"), "internal tool names stay off the transcript: {text}");
    assert_eq!(
        user_texts(&rows),
        vec!["开".to_owned()],
        "the notice never impersonates the person"
    );

    // 文档里的工具 part 标成失败，模型侧历史照常收着错误原文、但不含提示。
    assert!(
        rows.iter().any(|entry| entry.parts.iter().any(|part| matches!(
            part,
            MessagePart::Tool { is_error: true, .. }
        ))),
        "tool part marked failed: {rows:?}"
    );
    let log = TurnLog::new(&nia_bot::BotFiles::new(core.bot.folder(&bot.folder)));
    let history = format!("{:?}", log.history());
    assert!(
        !history.contains("[工具调用失败]"),
        "the visible notice is not fed back into the model history"
    );
    core.shutdown().await;
}

/// 崩溃恢复：引擎在原生轮次中途退出，重启后自动接回同一轮并完成派单，不重复开单。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_turn_revives_after_restart_without_duplicate_ticket() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("data");
    let chat = "chat_native_recover";

    {
        let before = open(&data_dir);
        before.sessions.set_no_ipc_port();
        create_chat(&before, chat).await;
        make_native_bot(
            &before,
            chat,
            "scripted",
            None,
            None,
            NativeProvider::Anthropic,
        );
        let calls = Arc::new(AtomicUsize::new(0));
        install_test_factory(&before, calls, |_| {
            Arc::new(HangingModel {
                first: "正在排查导出失败…".into(),
            })
        });
        before
            .doc_host
            .queue_message(chat, "修一下导出失败，别提交", Vec::new())
            .expect("queue message");
        wait_for(
            || assistant_text(&entries(&before, chat)).contains("正在排查导出失败…"),
            "first attempt to stream",
        )
        .await;
        before.shutdown().await;
    }

    let after = open(&data_dir);
    after.sessions.set_no_ipc_port();
    let calls = Arc::new(AtomicUsize::new(0));
    install_test_factory(&after, calls.clone(), |_| {
        Arc::new(ScriptedModel::new(vec![
            tool_turn(
                "我来开单。",
                "revive_1",
                BOT_TICKET_CREATE,
                json!({"title":"修导出失败","request":"修一下导出失败，别提交","project":"nia"}),
            ),
            reply("NIA-1 已排队。"),
        ]))
    });
    // 重新打开聊天文档会触发运行日志的恢复流程。
    let _ = entries(&after, chat);
    wait_for(
        || assistant_text(&entries(&after, chat)).contains("NIA-1 已排队。"),
        "revived native turn to finish after restart",
    )
    .await;
    wait_for(|| idle(&after, chat), "revived session to settle Idle").await;
    assert_eq!(calls.load(Ordering::SeqCst), 1, "revived once");
    let tickets = after.bot.store().tickets("bot_native_session", None).unwrap();
    assert_eq!(tickets.len(), 1, "idempotent dispatch across restart");
    assert_eq!(tickets[0].title, "修导出失败");
    let rows = entries(&after, chat);
    assert_eq!(
        user_texts(&rows),
        vec!["修一下导出失败，别提交".to_owned()],
        "the recovered message is not duplicated"
    );
    assert!(assistant_text(&rows).contains("NIA-1 已排队。"));
    after.shutdown().await;
}


struct OverflowOnceModel {
    requests: std::sync::Mutex<Vec<ModelRequest>>,
}

#[async_trait]
impl ChatModel for OverflowOnceModel {
    async fn stream(&self, request: ModelRequest) -> Result<ModelStream, ModelError> {
        let mut requests = self.requests.lock().unwrap();
        requests.push(request);
        if requests.len() == 1 {
            return Err(ModelError::Status {
                status: 400,
                body: r#"{"error":{"message":"prompt is too long: 250000 tokens > 200000 maximum"}}"#
                    .into(),
            });
        }
        let stream = futures::stream::iter(vec![
            Ok(StreamEvent::TextDelta("折叠后回答。".into())),
            Ok(StreamEvent::Done {
                stop_reason: Some("end_turn".into()),
            }),
        ]);
        Ok(Box::pin(stream))
    }

    fn name(&self) -> &str {
        "overflow-once"
    }
}

/// 上下文超长时更激进折叠后只重试一次，且把模型回复正常返回。
#[tokio::test]
async fn context_overflow_retries_once_with_aggressive_fold() {
    let fx = fixture();
    let log = TurnLog::new(&fx.frontdesk.files());
    for index in 0..12 {
        log.append(&nia_engine::bot::native::StoredTurn {
            turn_id: format!("old_{index}"),
            at: "2026-12-20T10:00:00Z".into(),
            source: "chat".into(),
            message_id: format!("old_msg_{index}"),
            user_text: format!("旧问题 {index}"),
            reply: format!("旧回答 {index}：这是一段足够长的历史内容，用来推动检查点折叠。"),
            transcript: vec![Message::assistant(format!(
                "旧回答 {index}：这是一段足够长的历史内容，用来推动检查点折叠。"
            ))],
        })
        .unwrap();
    }
    let model = Arc::new(OverflowOnceModel {
        requests: std::sync::Mutex::new(Vec::new()),
    });
    let outcome = fx
        .frontdesk
        .run_turn(
            model.clone(),
            NativeTurnInput::user("turn_over", "msg_over", "继续刚才的事情"),
            None,
        )
        .await
        .expect("overflow retried once");
    assert_eq!(outcome.reply, "折叠后回答。");
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 2, "exactly one retry");
    let first_len = requests[0].messages.len();
    let second_len = requests[1].messages.len();
    assert!(
        second_len < first_len,
        "aggressive fold shrinks history: {first_len} -> {second_len}"
    );
}


struct FallbackHarness;

#[async_trait]
impl Harness for FallbackHarness {
    fn id(&self) -> HarnessId {
        HarnessId::Mock
    }
    fn display_name(&self) -> &str {
        "fallback"
    }
    fn supports_steering(&self) -> bool {
        false
    }
    fn steering_mode(&self) -> SteeringMode {
        SteeringMode::TurnBoundary
    }
    fn reasoning_levels(&self) -> &[ReasoningLevel] {
        &[]
    }
    async fn models(&self) -> Result<Vec<Model>, HarnessError> {
        Ok(Vec::new())
    }
    async fn run(
        &self,
        request: RunRequest,
        _controls: RunControls,
    ) -> Result<BoxStream<'static, Result<ProtoAgentEvent, HarnessError>>, HarnessError> {
        let events = vec![
            Ok(ProtoAgentEvent::SessionStarted {
                harness: HarnessId::Mock,
                model: "fallback".into(),
                tools: Vec::new(),
                cwd: request.cwd,
                session_id: "fallback-session".into(),
                assistant_message_id: "fallback-assistant".into(),
            }),
            Ok(ProtoAgentEvent::TextDelta {
                text: "harness fallback reply".into(),
            }),
            Ok(ProtoAgentEvent::Done {
                status: DoneStatus::Completed,
                result: None,
                error: None,
                session_id: Some("fallback-session".into()),
            }),
        ];
        Ok(futures::stream::iter(events).boxed())
    }
}

/// 原生配置缺凭据/端点时不再悄悄回退到 Claude Code，而是在聊天里报配置错误。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_config_without_credentials_reports_config_error_not_harness_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("data");
    let registry = default_registry();
    registry.register(Arc::new(FallbackHarness));
    let core = EngineCore::assemble(&data_dir, Arc::new(registry), HarnessId::Mock, None)
        .expect("engine core assembles");
    core.sessions.set_no_ipc_port();
    let chat = "chat_fallback";
    create_chat(&core, chat).await;
    // OpenAI 兼容端点缺 baseUrl：model_for_bot 必然失败。
    make_native_bot(&core, chat, "qwen-local", None, None, NativeProvider::OpenAiCompat);
    core.doc_host
        .queue_message(chat, "你好", Vec::new())
        .expect("queue message");
    wait_for(
        || {
            entries(&core, chat).iter().any(|entry| {
                entry.parts.iter().any(|part| {
                    matches!(part, MessagePart::Error { message, .. } if message.contains("前台模型尚未配置"))
                })
            })
        },
        "configuration error in the chat doc",
    )
    .await;
    assert!(
        !assistant_text(&entries(&core, chat)).contains("harness fallback reply"),
        "must not fall back to the CLI harness"
    );
    wait_for(
        || {
            core.sessions
                .session_status(chat)
                .is_some_and(|session| session.status != SessionStatus::Working)
        },
        "session to settle after config error",
    )
    .await;
    core.shutdown().await;
}

// ---------------------------------------------------------------------------
// 真实端到端冒烟：本机检测到的真实模型做前台 → 派单 → 真实编码代理做 worker → 完成
// 默认忽略，显式运行：
//   cargo nextest run -p nia-engine --test bot_native --run-ignored only -E 'test(real_frontdesk_dispatches_real_worker_to_done)'
// ---------------------------------------------------------------------------

async fn wait_until<F>(secs: u64, mut predicate: F, what: &str)
where
    F: FnMut() -> bool,
{
    let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
    while !predicate() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out after {secs}s waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

fn chat_debug(core: &EngineCore, chat: &str) -> String {
    entries(core, chat)
        .iter()
        .map(|entry| {
            let parts: Vec<String> = entry
                .parts
                .iter()
                .map(|part| match part {
                    MessagePart::Text { text, .. } => format!("text:{text}"),
                    MessagePart::Error { message, .. } => format!("error:{message}"),
                    MessagePart::Tool { call, is_error, .. } => format!("tool:{call:?}:err={is_error}"),
                    other => format!("{other:?}"),
                })
                .collect();
            format!("{:?}: {}", entry.role, parts.join(" | "))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn git_ok(dir: &Path, args: &[&str]) {
    let status = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "Nia")
        .env("GIT_AUTHOR_EMAIL", "nia@example.com")
        .env("GIT_COMMITTER_NAME", "Nia")
        .env("GIT_COMMITTER_EMAIL", "nia@example.com")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .expect("git runs");
    assert!(status.success(), "git {args:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "calls a real local provider and spawns a real coding-agent worker"]
async fn real_frontdesk_dispatches_real_worker_to_done() {
    let dir = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    git_ok(repo.path(), &["init", "-b", "main"]);
    std::fs::write(repo.path().join("README.md"), "# calc\n\nSmall python calculator.\n").unwrap();
    std::fs::write(
        repo.path().join("calc.py"),
        "def add(a, b):\n    \"\"\"Return the sum of a and b.\"\"\"\n    return a - b\n",
    )
    .unwrap();
    std::fs::write(
        repo.path().join("test_calc.py"),
        "import unittest\nfrom calc import add\n\nclass CalcTest(unittest.TestCase):\n    def test_add(self):\n        self.assertEqual(add(2, 3), 5)\n        self.assertEqual(add(-1, 1), 0)\n\nif __name__ == \"__main__\":\n    unittest.main()\n",
    )
    .unwrap();
    git_ok(repo.path(), &["add", "."]);
    git_ok(repo.path(), &["commit", "-m", "initial"]);

    let data = dir.path().join("data");
    let core = open(&data);
    core.sessions.set_no_ipc_port();
    let worktrees = dir.path().join("worktrees");
    core.repos
        .set_worktree_settings(nia_proto::WorktreeSettings {
            use_custom_directory: true,
            custom_directory: Some(worktrees.to_string_lossy().to_string()),
        })
        .await
        .unwrap();
    core.workspace
        .create_space(
            "space-real",
            &core.device_id,
            repo.path().to_string_lossy().as_ref(),
            Some("repo".into()),
            true,
        )
        .unwrap();

    let rpc = nia_rpc::memory_client(core.rpc_service());
    let bot: serde_json::Value = rpc
        .call(
            "CreateBot",
            json!({
                "name": "修 bug 管家",
                "soul": "你是负责修复小 bug 的 Bot。收到明确任务时先开一个 Issue 派给 worker，再向用户确认已派单。",
                "policy": {
                    "maxConcurrentTickets": 1,
                    "access": "full-access",
                    "sandbox": "workspace-write"
                },
                "projects": [{
                    "spaceId": "space-real",
                    "alias": "repo",
                    "baseBranch": "main",
                    "checkout": "worktree"
                }]
            }),
        )
        .await
        .expect("CreateBot");
    println!("bot created: {}", bot);
    let bot_id = bot["id"].as_str().expect("bot id").to_owned();
    let home = bot["homeChatId"].as_str().expect("home chat").to_owned();
    assert_eq!(
        bot["policy"]["runtime"]["frontdesk"]["kind"].as_str(),
        Some("native"),
        "CreateBot must auto-configure the native frontdesk from local provider config: {bot}"
    );
    assert!(
        bot["policy"]["runtime"]["frontdesk"]["model"].is_string(),
        "native frontdesk has a real model: {bot}"
    );
    assert_eq!(
        bot["harness"].as_str(),
        Some("claude-code"),
        "worker keeps the coding harness: {bot}"
    );
    assert!(
        bot["policy"]["runtime"].get("worker").is_none(),
        "worker inherits bot default, not forced native: {bot}"
    );

    // 1) 开场自我介绍由真实原生前台模型完成。
    wait_until(
        240,
        || {
            let rows = entries(&core, &home);
            !assistant_text(&rows).trim().is_empty()
                || rows.iter().any(|entry| entry.parts.iter().any(|p| matches!(p, MessagePart::Error { .. })))
        },
        "real native frontdesk opening reply",
    )
    .await;
    wait_until(
        60,
        || {
            core.sessions
                .session_status(&home)
                .is_some_and(|s| s.status != SessionStatus::Working)
        },
        "opening turn to settle",
    )
    .await;
    let opening_rows = entries(&core, &home);
    println!("--- home after opening ---\n{}", chat_debug(&core, &home));
    assert!(
        !opening_rows
            .iter()
            .any(|entry| entry.parts.iter().any(|p| matches!(p, MessagePart::Error { .. }))),
        "opening must not error:\n{}",
        chat_debug(&core, &home)
    );
    assert!(
        !assistant_text(&opening_rows).contains("harness fallback"),
        "opening must be native, not harness fallback"
    );

    // 2) 用户真实需求：原生前台用 bot_ticket_create 开单。
    let request = "repo 项目的 calc.py 里 add 函数写错了（现在返回 a - b）。请修复成返回 a + b，并用 python3 -m unittest 验证通过。修完在本地当前分支提交即可，不要推送，也不要创建 PR。完成后在最终回复里按 worker.md 写明状态（完成）、改了哪些文件、跑了什么验证。";
    core.doc_host
        .queue_message(&home, request, Vec::new())
        .expect("queue real request");
    wait_until(
        240,
        || !core.bot.store().tickets(&bot_id, None).unwrap().is_empty(),
        "real native frontdesk to dispatch a ticket via bot_ticket_create",
    )
    .await;
    wait_until(
        120,
        || {
            core.sessions
                .session_status(&home)
                .is_some_and(|s| s.status != SessionStatus::Working)
        },
        "home turn after dispatch to settle",
    )
    .await;
    println!("--- home after dispatch ---\n{}", chat_debug(&core, &home));
    let tickets = core.bot.store().tickets(&bot_id, None).unwrap();
    assert_eq!(tickets.len(), 1, "frontdesk opened one ticket");
    let ticket_id = tickets[0].id.clone();
    println!("ticket dispatched: {tickets:?}");
    assert_eq!(tickets[0].project.alias, "repo");
    assert!(tickets[0].request.contains("calc.py"), "{}", tickets[0].request);
    assert!(
        entries(&core, &home).iter().any(|entry| entry.parts.iter().any(|p| matches!(
            p,
            MessagePart::Tool {
                call: ProtoToolCall::Mcp { server, tool, .. },
                is_error: false,
                ..
            } if server == "bot" && tool == "bot_ticket_create"
        ))),
        "ticket was created through the real native tool call"
    );

    // 3) 调度器派真实 worker（Claude Code harness）到独立 worktree 干活，直到 Issue 完成。
    let deadline = tokio::time::Instant::now() + Duration::from_secs(900);
    let mut last_status = String::new();
    let final_ticket: serde_json::Value = loop {
        let reply: serde_json::Value = rpc
            .call("GetTicket", json!({ "ticketId": ticket_id }))
            .await
            .expect("GetTicket");
        let ticket = reply["ticket"].clone();
        let status = ticket["status"].as_str().unwrap_or_default().to_owned();
        if status != last_status {
            println!("ticket status -> {status}: {ticket}");
            last_status = status.clone();
        }
        if matches!(status.as_str(), "done" | "cancelled" | "failed") {
            break ticket;
        }
        if tokio::time::Instant::now() >= deadline {
            let events = core.bot.store().events(&ticket_id).unwrap_or_default();
            let worker = ticket["workerChatId"].as_str();
            let worker_debug = worker.map(|chat| chat_debug(&core, chat)).unwrap_or_default();
            panic!("ticket did not finish in 900s; last={ticket}; events={events:?}; worker chat:\n{worker_debug}");
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    };
    println!("--- final ticket ---\n{final_ticket}");
    let events = core.bot.store().events(&ticket_id).unwrap_or_default();
    println!("--- ticket events ---\n{events:?}");
    if let Some(worker) = final_ticket["workerChatId"].as_str() {
        println!("--- worker chat ---\n{}", chat_debug(&core, worker));
    }
    assert_eq!(
        final_ticket["status"].as_str(),
        Some("done"),
        "real worker ticket must complete: {final_ticket}"
    );
    assert!(
        final_ticket["result"]["summary"]
            .as_str()
            .is_some_and(|summary| !summary.trim().is_empty()),
        "ticket carries the worker's result: {final_ticket}"
    );
    let worktree = final_ticket["worktree"]["path"].as_str().expect("worktree path");
    let calc = std::fs::read_to_string(Path::new(worktree).join("calc.py")).expect("calc.py in worktree");
    assert!(calc.contains("a + b"), "worker fixed calc.py in its worktree: {calc}");
    assert!(
        final_ticket["worktree"]["branch"]
            .as_str()
            .is_some_and(|branch| branch.starts_with("nia/NIA-")),
        "worker branch recorded: {final_ticket}"
    );

    // 4) 主会话收到 Issue 完成通知（由原生前台或 reporter 落进 home chat）。
    wait_until(
        180,
        || {
            let before = opening_rows.len();
            let rows = entries(&core, &home);
            rows.len() > before && rows.iter().skip(before).any(|entry| entry.role == MessageRole::User)
        },
        "home chat receives the ticket completion notice",
    )
    .await;
    wait_until(
        120,
        || {
            core.sessions
                .session_status(&home)
                .is_some_and(|s| s.status != SessionStatus::Working)
        },
        "home notification turn to settle",
    )
    .await;
    println!("--- home after completion ---\n{}", chat_debug(&core, &home));
    let final_home = entries(&core, &home);
    let notice_text = final_home
        .iter()
        .skip(opening_rows.len())
        .flat_map(|entry| entry.parts.iter())
        .filter_map(|part| match part {
            MessagePart::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        notice_text.contains(&ticket_id),
        "home chat mentions the finished ticket {ticket_id}: {notice_text}"
    );

    core.shutdown().await;
}

fn write_own_skill(fx: &Fixture, name: &str, frontmatter_extra: &str, body: &str) -> std::path::PathBuf {
    let dir = fx.frontdesk.files().skills_dir().join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: 说人话\n{frontmatter_extra}---\n\n{body}\n"),
    )
    .unwrap();
    dir
}

#[tokio::test]
async fn own_skills_are_listed_read_and_slash_invocation_injects_the_body() {
    let fx = fixture();
    write_own_skill(&fx, "bro", "disable-model-invocation: true\n", "Restate your last message simply.");

    // 1) 模型主动读 disable-model-invocation 的 skill：没有 /bro 调用时被拒绝。
    let model = Arc::new(ScriptedModel::new(vec![
        tool_turn("", "c1", BOT_SKILL_READ, json!({"name": "bro"})),
        reply("不能说人话，换个说法。"),
    ]));
    let outcome = fx
        .frontdesk
        .run_turn(model.clone(), NativeTurnInput::user("turn_s1", "msg_s1", "刚才那句太绕了"), None)
        .await
        .unwrap();
    assert!(outcome.tool_calls[0].is_error, "{:?}", outcome.tool_calls[0]);
    assert!(outcome.tool_calls[0].output.contains("disable-model-invocation"));
    let first = &model.requests()[0];
    assert!(first.system.contains("<bot_skills>"), "{}", first.system);
    assert!(first.system.contains("- bro："), "{}", first.system);
    assert!(!first.system.contains("Restate your last message"), "body stays out of the prompt");

    // 2) 允许模型主动使用的内置 bot-guide 可直接读。
    let model = Arc::new(ScriptedModel::new(vec![
        tool_turn("", "c2", BOT_SKILL_READ, json!({"name": "bot-guide"})),
        reply("看过了。"),
    ]));
    let outcome = fx
        .frontdesk
        .run_turn(model, NativeTurnInput::user("turn_s2", "msg_s2", "怎么开单"), None)
        .await
        .unwrap();
    assert!(!outcome.tool_calls[0].is_error, "{:?}", outcome.tool_calls[0]);
    assert!(outcome.tool_calls[0].output.contains("bot_ticket_create"));

    // 3) 用户显式 /bro 调用：正文附在本轮消息后面，模型读它也不再被拦。
    let model = Arc::new(ScriptedModel::new(vec![
        tool_turn("", "c3", BOT_SKILL_READ, json!({"name": "bro"})),
        reply("我简单说：刚才那步失败了，重试一次就好。"),
    ]));
    let outcome = fx
        .frontdesk
        .run_turn(model.clone(), NativeTurnInput::user("turn_s3", "msg_s3", "/bro 换个说法"), None)
        .await
        .unwrap();
    assert!(!outcome.tool_calls[0].is_error, "{:?}", outcome.tool_calls[0]);
    assert!(outcome.tool_calls[0].output.contains("Restate your last message simply."));
    let user_text = model.requests()[0].messages.last().unwrap().text();
    assert!(user_text.contains("<invoked_skill name=\"bro\">"), "{user_text}");
    assert!(user_text.contains("Restate your last message simply."), "{user_text}");
    assert!(user_text.contains("/bro 换个说法"), "{user_text}");
}

#[tokio::test]
async fn skill_install_needs_a_verbatim_user_request_and_lands_in_both_roots() {
    let fx = fixture();
    let source_dir = fx.frontdesk.files().root().join("incoming/bro");
    std::fs::create_dir_all(&source_dir).unwrap();
    std::fs::write(
        source_dir.join("SKILL.md"),
        "---\nname: bro\ndescription: 说人话\ndisable-model-invocation: true\n---\n\nRestate simply.\n",
    )
    .unwrap();

    // 没有用户原话授权的轮次（notice）不能安装，但可以列目录。
    let model = Arc::new(ScriptedModel::new(vec![
        tool_turn("", "c1", BOT_SKILL_LIST, json!({})),
        reply("列一下。"),
    ]));
    let outcome = fx
        .frontdesk
        .run_turn(model, NativeTurnInput::notice("turn_i1", "msg_i1", "worker 回报"), None)
        .await
        .unwrap();
    assert!(!outcome.tool_calls[0].is_error, "{:?}", outcome.tool_calls[0]);
    assert!(outcome.tool_calls[0].output.contains("bot-guide"), "{}", outcome.tool_calls[0].output);

    let source = source_dir.to_string_lossy().into_owned();
    let model = Arc::new(ScriptedModel::new(vec![
        tool_turn(
            "",
            "c2",
            BOT_SKILL_INSTALL,
            json!({"source": source, "request": "给我装一个 skill"}),
        ),
        reply("装不了。"),
    ]));
    let outcome = fx
        .frontdesk
        .run_turn(model, NativeTurnInput::notice("turn_i2", "msg_i2", "worker 回报"), None)
        .await
        .unwrap();
    assert!(outcome.tool_calls[0].is_error, "{:?}", outcome.tool_calls[0]);
    assert!(!fx.frontdesk.files().skills_dir().join("bro").exists());

    // 有原话但 quote 不是用户说过的也不行。
    let model = Arc::new(ScriptedModel::new(vec![
        tool_turn(
            "",
            "c3",
            BOT_SKILL_INSTALL,
            json!({"source": source, "request": "给我装一个 skill"}),
        ),
        reply("引用不对。"),
    ]));
    let outcome = fx
        .frontdesk
        .run_turn(model, NativeTurnInput::user("turn_i3", "msg_i3", "今天天气怎么样"), None)
        .await
        .unwrap();
    assert!(outcome.tool_calls[0].is_error, "{:?}", outcome.tool_calls[0]);
    assert!(!fx.frontdesk.files().skills_dir().join("bro").exists());

    // 原话逐字相符时安装成功，两处目录都出现，回执带名称。
    let model = Arc::new(ScriptedModel::new(vec![
        tool_turn(
            "",
            "c4",
            BOT_SKILL_INSTALL,
            json!({"source": source, "request": "给自己装一下 bro skill"}),
        ),
        reply("已装好 bro。"),
    ]));
    let outcome = fx
        .frontdesk
        .run_turn(
            model,
            NativeTurnInput::user("turn_i4", "msg_i4", "给自己装一下 bro skill"),
            None,
        )
        .await
        .unwrap();
    let call = &outcome.tool_calls[0];
    assert!(!call.is_error, "{call:?}");
    assert!(call.receipt.as_deref().unwrap_or("").contains("已安装 skill「bro」"), "{call:?}");
    assert!(call.output.contains("\"installed\":\"bro\""), "{}", call.output);
    let files = fx.frontdesk.files();
    assert!(files.skills_dir().join("bro/SKILL.md").is_file());
    assert!(files.claude_skills_dir().join("bro/SKILL.md").is_file());

    // 下一轮系统提示的索引和 /bro 调用都认得它。
    let model = Arc::new(ScriptedModel::new(vec![reply("好。")]));
    fx.frontdesk
        .run_turn(model.clone(), NativeTurnInput::user("turn_i5", "msg_i5", "/bro 再说一遍"), None)
        .await
        .unwrap();
    let request = &model.requests()[0];
    assert!(request.system.contains("- bro：说人话（/bro，仅用户 /调用时使用）"), "{}", request.system);
    let user_text = request.messages.last().unwrap().text();
    assert!(user_text.contains("<invoked_skill name=\"bro\">"), "{user_text}");
    assert!(user_text.contains("Restate simply."), "{user_text}");
}

#[tokio::test]
async fn schedule_tools_need_a_verbatim_user_request_and_resource_scope() {
    let fx = fixture();
    let quote = "每天 18:00 帮我生成一份依赖更新检查报告";

    // A notice turn (no user words) cannot create a schedule.
    let model = Arc::new(ScriptedModel::new(vec![
        tool_turn(
            "",
            "s1",
            BOT_SCHEDULE_CREATE,
            json!({"name": "依赖巡检", "prompt": "检查依赖更新并写报告", "time": "18:00", "request": "每天 18:00 帮我生成依赖更新检查报告"}),
        ),
        reply("没有授权。"),
    ]));
    let outcome = fx
        .frontdesk
        .run_turn(model, NativeTurnInput::notice("turn_s1", "msg_s1", "[定时任务回报] 摘要"), None)
        .await
        .unwrap();
    assert!(outcome.tool_calls[0].is_error, "{:?}", outcome.tool_calls[0]);
    assert!(outcome.tool_calls[0].output.contains("没有用户原话授权"), "{}", outcome.tool_calls[0].output);
    assert!(fx.core.bot.store().scheduled_tasks_for_bot(&fx.bot.id).unwrap().is_empty());

    // User words that do not contain the quote are refused.
    let model = Arc::new(ScriptedModel::new(vec![
        tool_turn(
            "",
            "s2",
            BOT_SCHEDULE_CREATE,
            json!({"name": "依赖巡检", "prompt": "检查依赖更新并写报告", "time": "18:00", "request": quote}),
        ),
        reply("引用不对。"),
    ]));
    let outcome = fx
        .frontdesk
        .run_turn(model, NativeTurnInput::user("turn_s2", "msg_s2", "今天天气怎么样"), None)
        .await
        .unwrap();
    assert!(outcome.tool_calls[0].is_error, "{:?}", outcome.tool_calls[0]);
    assert!(outcome.tool_calls[0].output.contains("逐字引用"), "{}", outcome.tool_calls[0].output);
    assert!(fx.core.bot.store().scheduled_tasks_for_bot(&fx.bot.id).unwrap().is_empty());

    // A verbatim quote creates the task; the receipt names id, schedule and
    // the next run time, and the list returns it with its owner.
    let model = Arc::new(ScriptedModel::new(vec![
        tool_turn(
            "",
            "s3",
            BOT_SCHEDULE_CREATE,
            json!({"name": "依赖巡检", "prompt": "检查依赖更新并写报告", "time": "18:00", "project": "nia", "request": quote}),
        ),
        reply("已创建。"),
    ]));
    let words = format!("以后{quote}，这是定时任务");
    let outcome = fx
        .frontdesk
        .run_turn(model, NativeTurnInput::user("turn_s3", "msg_s3", &words), None)
        .await
        .unwrap();
    let call = &outcome.tool_calls[0];
    assert!(!call.is_error, "{call:?}");
    let receipt = call.receipt.as_deref().unwrap_or("");
    assert!(receipt.contains("已创建定时任务 st_"), "{receipt}");
    assert!(receipt.contains("每天 18:00"), "{receipt}");
    assert!(receipt.contains("下次触发"), "{receipt}");
    let view: serde_json::Value = serde_json::from_str(&call.output).unwrap();
    assert_eq!(view["scheduleText"], "每天 18:00");
    assert_eq!(view["project"], "nia");
    assert!(view["id"].as_str().unwrap().starts_with("st_"));
    let task_id = view["id"].as_str().unwrap().to_owned();
    let tasks = fx.core.bot.store().scheduled_tasks_for_bot(&fx.bot.id).unwrap();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].id, task_id);
    assert_eq!(tasks[0].project_name.as_deref(), Some("nia"));
    assert_eq!(tasks[0].bot_id.as_deref(), Some(fx.bot.id.as_str()));

    // List is read-only and works; pausing needs its own verbatim quote.
    let model = Arc::new(ScriptedModel::new(vec![
        tool_turn("", "s4", BOT_SCHEDULE_LIST, json!({})),
        reply("查到了。"),
    ]));
    let outcome = fx
        .frontdesk
        .run_turn(model, NativeTurnInput::user("turn_s4", "msg_s4", "有哪些定时任务"), None)
        .await
        .unwrap();
    assert!(!outcome.tool_calls[0].is_error, "{:?}", outcome.tool_calls[0]);
    assert!(outcome.tool_calls[0].output.contains("依赖巡检"), "{}", outcome.tool_calls[0].output);

    let model = Arc::new(ScriptedModel::new(vec![
        tool_turn(
            "",
            "s5",
            BOT_SCHEDULE_UPDATE,
            json!({"taskId": task_id, "enabled": false, "request": "先停用一下"}),
        ),
        reply("已停用。"),
    ]));
    let outcome = fx
        .frontdesk
        .run_turn(
            model,
            NativeTurnInput::user("turn_s5", "msg_s5", "先停用一下那个依赖巡检"),
            None,
        )
        .await
        .unwrap();
    let call = &outcome.tool_calls[0];
    assert!(!call.is_error, "{call:?}");
    assert!(call.receipt.as_deref().unwrap_or("").contains("已停用"), "{call:?}");
    let paused = fx.core.bot.store().scheduled_task(&task_id).unwrap().unwrap();
    assert!(!paused.enabled);
    assert!(paused.next_run_at.is_none());
    assert_eq!(paused.bot_id.as_deref(), Some(fx.bot.id.as_str()));

    // A notice turn cannot pause it either.
    let model = Arc::new(ScriptedModel::new(vec![
        tool_turn(
            "",
            "s6",
            BOT_SCHEDULE_UPDATE,
            json!({"taskId": task_id, "enabled": true, "request": "先停用一下"}),
        ),
        reply("不行。"),
    ]));
    let outcome = fx
        .frontdesk
        .run_turn(model, NativeTurnInput::notice("turn_s6", "msg_s6", "worker 回报"), None)
        .await
        .unwrap();
    assert!(outcome.tool_calls[0].is_error, "{:?}", outcome.tool_calls[0]);
    assert!(!fx.core.bot.store().scheduled_task(&task_id).unwrap().unwrap().enabled);
}

/// A tool_use reply for `bot_ask_question`, shaped like Anthropic's SSE.
fn ask_question_reply() -> MockReply {
    let body = sse(&[
        json!({"type":"message_start","message":{"usage":{"input_tokens":180,"output_tokens":1}}}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"toolu_ask","name":"bot_ask_question","input":{}}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"header\":\"合并确认\",\"question\":\"PR #231 检查全过，要合并吗？\",\"options\":[\"合并 PR\",\"先不合并\"]}"}}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":20}}),
        json!({"type":"message_stop"}),
    ]);
    MockReply {
        status: 200,
        reason: "OK",
        content_type: "text/event-stream",
        body,
    }
}

#[tokio::test]
async fn ask_question_waits_for_the_overlay_and_feeds_the_answer_into_the_turn() {
    let fx = fixture();
    let pending: Arc<Mutex<Option<tokio::sync::oneshot::Sender<Vec<UserInputAnswer>>>>> =
        Arc::new(Mutex::new(None));
    let asked: Arc<Mutex<Vec<UserInputQuestion>>> = Arc::new(Mutex::new(Vec::new()));
    let ask: AskUserFn = {
        let pending = pending.clone();
        let asked = asked.clone();
        Arc::new(move |questions| {
            *asked.lock().unwrap() = questions;
            let (tx, rx) = tokio::sync::oneshot::channel();
            *pending.lock().unwrap() = Some(tx);
            rx
        })
    };
    let frontdesk = fx.frontdesk.with_ask_user(ask);
    let model = Arc::new(ScriptedModel::new(vec![
        tool_turn(
            "",
            "ask1",
            BOT_ASK_QUESTION,
            json!({
                "header": "合并确认",
                "question": "PR #231 检查全过，要合并吗？",
                "options": ["合并 PR", "先不合并"]
            }),
        ),
        tool_turn(
            "",
            "ticket1",
            BOT_TICKET_CREATE,
            json!({
                "title": "合并 PR",
                "request": "合并 PR",
                "project": "nia",
                "brief": "合入后不发布"
            }),
        ),
        reply("已按你的选择开单。"),
    ]));
    let run = frontdesk.run_turn(
        model,
        NativeTurnInput::user("turn_ask", "msg_ask", "帮我处理一下 PR"),
        None,
    );
    let drive = async {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            if pending.lock().unwrap().is_some() {
                break;
            }
            assert!(tokio::time::Instant::now() < deadline, "ask bridge was never called");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        // The tool is parked on the overlay answer: only now do we deliver it.
        let tx = pending.lock().unwrap().take().unwrap();
        tx.send(vec![UserInputAnswer {
            question_id: "q1".into(),
            labels: vec!["合并 PR".into()],
        }])
        .unwrap();
    };
    let (outcome, ()) = tokio::join!(run, drive);
    let outcome = outcome.unwrap();

    // The question uses the existing session shape, not a second card format.
    let asked = asked.lock().unwrap();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].id, "q1");
    assert_eq!(asked[0].header, "合并确认");
    assert_eq!(asked[0].question, "PR #231 检查全过，要合并吗？");
    assert_eq!(asked[0].options, vec!["合并 PR", "先不合并"]);
    assert!(!asked[0].multi_select);

    assert_eq!(outcome.tool_calls.len(), 2);
    let ask_call = &outcome.tool_calls[0];
    assert!(!ask_call.is_error, "{ask_call:?}");
    assert!(ask_call.output.contains("\"status\":\"answered\""), "{}", ask_call.output);
    assert!(ask_call.output.contains("\"selected\":[\"合并 PR\"]"), "{}", ask_call.output);
    assert!(ask_call.output.contains("\"userInput\":\"合并 PR\""), "{}", ask_call.output);
    assert!(
        ask_call.receipt.as_deref().unwrap_or("").contains("用户选择：合并 PR"),
        "{ask_call:?}"
    );

    // The chosen label is now the user's words for this turn: a later tool in
    // the same round can quote it even though the typed text never said it.
    let ticket_call = &outcome.tool_calls[1];
    assert!(!ticket_call.is_error, "{ticket_call:?}");
    let tickets = fx.core.bot.store().tickets(&fx.bot.id, None).unwrap();
    assert_eq!(tickets.len(), 1);
    assert_eq!(tickets[0].request, "合并 PR");
    assert_eq!(outcome.reply, "已按你的选择开单。");
}

#[tokio::test]
async fn ask_question_rejects_bad_input_and_never_invents_an_answer() {
    // No bridge wired (e.g. a channel where the overlay cannot show): the
    // tool refuses instead of pretending the user answered.
    let fx = fixture();
    let model = Arc::new(ScriptedModel::new(vec![
        tool_turn(
            "",
            "ask_no_bridge",
            BOT_ASK_QUESTION,
            json!({ "question": "要合并吗？", "options": ["合并", "先不合并"] }),
        ),
        reply("好。"),
    ]));
    let outcome = fx
        .frontdesk
        .run_turn(model, NativeTurnInput::user("turn_nb", "msg_nb", "PR 看一下"), None)
        .await
        .unwrap();
    assert!(outcome.tool_calls[0].is_error);
    assert!(
        outcome.tool_calls[0].output.contains("没有连接问题浮层"),
        "{}",
        outcome.tool_calls[0].output
    );

    // Bad option lists are rejected before anything is shown.
    let pending: Arc<Mutex<usize>> = Arc::new(Mutex::new(0));
    let ask: AskUserFn = {
        let pending = pending.clone();
        Arc::new(move |_| {
            *pending.lock().unwrap() += 1;
            let (_tx, rx) = tokio::sync::oneshot::channel();
            rx
        })
    };
    let frontdesk = NativeFrontDesk::new(deps(&fx.core), fx.bot.clone()).with_ask_user(ask);
    let bad = Arc::new(ScriptedModel::new(vec![
        tool_turn(
            "",
            "ask_bad",
            BOT_ASK_QUESTION,
            json!({ "question": "选哪个？", "options": ["只有一个"] }),
        ),
        reply("抱歉。"),
    ]));
    let outcome = frontdesk
        .run_turn(bad, NativeTurnInput::user("turn_bad", "msg_bad", "帮我选"), None)
        .await
        .unwrap();
    assert!(outcome.tool_calls[0].is_error);
    assert!(outcome.tool_calls[0].output.contains("2~3"), "{}", outcome.tool_calls[0].output);
    assert_eq!(*pending.lock().unwrap(), 0, "invalid args never reach the overlay");

    // A closed / unanswered overlay yields `closed`, not an invented choice,
    // and nothing enters the turn's user words.
    let ask: AskUserFn = Arc::new(move |_| {
        // A closed overlay resolves with no labels.
        let (tx, rx) = tokio::sync::oneshot::channel();
        let _ = tx.send(Vec::new());
        rx
    });
    let frontdesk = NativeFrontDesk::new(deps(&fx.core), fx.bot.clone()).with_ask_user(ask);
    let closed = Arc::new(ScriptedModel::new(vec![
        tool_turn(
            "",
            "ask_closed",
            BOT_ASK_QUESTION,
            json!({ "question": "要合并吗？", "options": ["合并", "先不合并"] }),
        ),
        reply("那我先不动。"),
    ]));
    let outcome = frontdesk
        .run_turn(closed, NativeTurnInput::user("turn_cl", "msg_cl", "PR 看一下"), None)
        .await
        .unwrap();
    let call = &outcome.tool_calls[0];
    assert!(!call.is_error, "{call:?}");
    assert!(call.output.contains("\"status\":\"closed\""), "{}", call.output);
    assert!(call.output.contains("\"note\""), "{}", call.output);
    assert!(call.receipt.as_deref().unwrap_or("").contains("用户未回答提问"), "{call:?}");

    // Heartbeat turns have nobody to click the overlay: refuse early.
    let ask: AskUserFn = Arc::new(move |_| {
        let (_tx, rx) = tokio::sync::oneshot::channel();
        rx
    });
    let frontdesk = NativeFrontDesk::new(deps(&fx.core), fx.bot.clone()).with_ask_user(ask);
    let heartbeat = Arc::new(ScriptedModel::new(vec![
        tool_turn(
            "",
            "ask_hb",
            BOT_ASK_QUESTION,
            json!({ "question": "要清理吗？", "options": ["清理", "先不动"] }),
        ),
        reply("无异常。"),
    ]));
    let mut hb_input = NativeTurnInput::notice("turn_hb", "msg_hb", "巡检");
    hb_input.source = "heartbeat".into();
    let outcome = frontdesk.run_turn(heartbeat, hb_input, None).await.unwrap();
    assert!(outcome.tool_calls[0].is_error);
    assert!(outcome.tool_calls[0].output.contains("心跳"), "{}", outcome.tool_calls[0].output);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ask_question_through_the_session_overlay_writes_and_resolves_the_input_part() {
    let dir = tempfile::tempdir().unwrap();
    let core = open(dir.path());
    core.sessions.set_no_ipc_port();
    let chat = "chat_native_ask_e2e";
    create_chat(&core, chat).await;
    let server = mock_server(vec![
        models_catalog_reply(),
        ask_question_reply(),
        plain_reply("收到，按你的选择：合并 PR。"),
    ]);
    let _bot = make_native_bot(
        &core,
        chat,
        "claude-native-test",
        Some(server.base_url.clone()),
        Some("native_slot_ask".into()),
        NativeProvider::Anthropic,
    );
    save_credential(&core.bot, "native_slot_ask", "sk-ask-secret").unwrap();

    core.doc_host
        .queue_message(chat, "PR 看完可以合吗", Vec::new())
        .expect("queue message");

    // The tool parks on RunControls::request_input; the session pipeline
    // writes the same open MessagePart::Input that the desktop overlay renders.
    let mut request_id: Option<String> = None;
    wait_for(
        || {
            let rows = entries(&core, chat);
            for entry in &rows {
                for part in &entry.parts {
                    if let MessagePart::Input {
                        request_id: id,
                        questions,
                        resolved,
                        ..
                    } = part
                    {
                        assert!(!*resolved, "the overlay question should start open");
                        assert_eq!(questions.len(), 1);
                        assert_eq!(questions[0].header, "合并确认");
                        assert_eq!(questions[0].question, "PR #231 检查全过，要合并吗？");
                        assert_eq!(questions[0].options, vec!["合并 PR", "先不合并"]);
                        request_id = Some(id.clone());
                        return true;
                    }
                }
            }
            false
        },
        "open input part from bot_ask_question",
    )
    .await;
    let request_id = request_id.expect("request id");
    // Nothing wrote a user message while asking.
    assert_eq!(user_texts(&entries(&core, chat)), vec!["PR 看完可以合吗".to_owned()]);
    assert_eq!(
        core.sessions.session_status(chat).map(|status| status.status),
        Some(SessionStatus::AwaitingInput)
    );

    // Picking an option is one explicit user answer on the existing channel.
    let delivered = core
        .sessions
        .respond_input(
            chat,
            &request_id,
            vec![UserInputAnswer {
                question_id: "q1".into(),
                labels: vec!["合并 PR".into()],
            }],
        )
        .unwrap();
    assert!(delivered, "live run should hold the pending resolver");

    wait_for(
        || assistant_text(&entries(&core, chat)).contains("收到，按你的选择：合并 PR。"),
        "final reply after the answer",
    )
    .await;
    wait_for(|| idle(&core, chat), "session to settle Idle").await;

    // The answer is persisted on the Input part (doc sync/restart), the
    // overlay closes, and no second user bubble was fabricated.
    let rows = entries(&core, chat);
    let input = rows
        .iter()
        .flat_map(|entry| entry.parts.iter())
        .find_map(|part| match part {
            MessagePart::Input { resolved, answers, .. } => Some((*resolved, answers.clone())),
            _ => None,
        })
        .expect("input part");
    assert!(input.0, "input part resolved after the answer");
    let answers = input.1.expect("answers recorded on the part");
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0].labels, vec!["合并 PR"]);
    assert_eq!(user_texts(&rows), vec!["PR 看完可以合吗".to_owned()]);
    let tool_error = rows
        .iter()
        .filter(|entry| entry.role == MessageRole::Assistant)
        .flat_map(|entry| entry.parts.iter())
        .find_map(|part| match part {
            MessagePart::Tool { is_error, resolved, .. } => Some((*is_error, *resolved)),
            _ => None,
        });
    assert_eq!(tool_error, Some((false, true)), "ask_question tool chip resolved ok");

    // The model saw the user's chosen label as the tool result.
    let requests = server.requests.lock().unwrap().clone();
    let turns: Vec<&String> = requests
        .iter()
        .filter(|request| request.starts_with("POST /v1/messages"))
        .collect();
    assert_eq!(turns.len(), 2, "ask + final reply: {requests:?}");
    assert!(turns[1].contains("tool_result"), "{}", turns[1]);
    assert!(turns[1].contains("合并 PR"), "{}", turns[1]);

    core.shutdown().await;
}
