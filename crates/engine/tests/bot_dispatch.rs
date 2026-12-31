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
    let upstream = tempfile::tempdir().unwrap();
    git(upstream.path(), &["init", "--bare", "-b", "main"]);
    git(repo.path(), &["remote", "add", "origin", upstream.path().to_str().unwrap()]);
    git(repo.path(), &["push", "-u", "origin", "main"]);
    let writer = tempfile::tempdir().unwrap();
    git(writer.path(), &["clone", upstream.path().to_str().unwrap(), "."]);
    std::fs::write(writer.path().join("upstream.txt"), "only on the refreshed base\n").unwrap();
    git(writer.path(), &["add", "."]);
    git(writer.path(), &["commit", "-m", "upstream-only change"]);
    git(writer.path(), &["push", "origin", "main"]);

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
    assert!(!repo.path().join("upstream.txt").exists(), "dispatch must not change the local checkout");
    assert!(std::path::Path::new(&path).join("upstream.txt").exists(), "worker must see the fetched base");
    let actual = core.repos.head_sha(std::path::Path::new(&path)).await.unwrap();
    assert_eq!(core.bot.store().worktree(&path).unwrap().unwrap().base_sha, actual);
    assert!(
        std::path::Path::new(&path).starts_with(worktrees.canonicalize().unwrap()),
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
    let wrong_turn = person.call(
        "QueueMessage", json!({ "chatId": worker, "text": "Start more work" }),
    ).await.unwrap_err();
    assert!(wrong_turn.to_string().contains("已结束"), "{wrong_turn}");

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


fn deps(core: &EngineCore) -> nia_engine::bot::BotDeps {
    nia_engine::bot::BotDeps {
        bot: core.bot.clone(),
        workspace: core.workspace.clone(),
        repos: core.repos.clone(),
        doc_host: core.doc_host.clone(),
        sessions: core.sessions.clone(),
        channels: std::sync::Arc::new(nia_engine::bot::channel_host::from_env()),
        change_requests: core.change_requests.clone(),
    }
}

/// A repository with one commit and a Bot whose project is on it, paused
/// until the test dispatches by hand.
async fn repo_bot(core: &EngineCore, dir: &std::path::Path, repo: &std::path::Path) -> String {
    git(repo, &["init", "-b", "main"]);
    std::fs::write(repo.join("README.md"), "the repo\n").unwrap();
    git(repo, &["add", "."]);
    git(repo, &["commit", "-m", "first"]);
    let worktrees = dir.join("worktrees");
    core.repos
        .set_worktree_settings(nia_proto::WorktreeSettings {
            use_custom_directory: true,
            custom_directory: Some(worktrees.to_string_lossy().to_string()),
        })
        .await
        .unwrap();
    core.workspace
        .create_space(
            "space-1",
            &core.device_id,
            repo.to_string_lossy().as_ref(),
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
    bot["id"].as_str().unwrap().to_owned()
}

fn ledger_ticket(core: &EngineCore, bot_id: &str, base_branch: &str) -> String {
    core.bot
        .store()
        .create_ticket(&nia_bot::NewTicket {
            bot_id: bot_id.to_string(),
            title: "Keep the tests green".into(),
            branch_slug: "force-green-suite".into(),
            brief: "The test suite fails on a lost row.".into(),
            done_means: "The suite passes.".into(),
            request: "please".into(),
            project: nia_proto::bot::ProjectBinding {
                space_id: "space-1".into(),
                alias: "repo".into(),
                base_branch: base_branch.into(),
                checkout: nia_proto::bot::CheckoutMode::Worktree,
                instructions: String::new(),
            },
            requester: None,
            completion_policy: Default::default(),
        })
        .unwrap()
        .id
}

/// A ticket opened by the native front desk picks a project from the
/// device's spaces; that binding has no base branch yet, and empty means the
/// repository's own default. Dispatch fills it in instead of failing.
#[tokio::test]
async fn a_ticket_opened_without_a_base_branch_takes_the_repositorys_default() {
    let dir = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let core = open(dir.path());
    let bot_id = repo_bot(&core, dir.path(), repo.path()).await;
    let ticket_id = ledger_ticket(&core, &bot_id, "");

    let started = nia_engine::bot::scheduler::dispatch_queued(&deps(&core)).await;
    assert_eq!(started, vec![ticket_id.clone()]);

    let ticket = core.bot.store().ticket(&ticket_id).unwrap().unwrap();
    assert_eq!(ticket.project.base_branch, "main");
    assert!(ticket.worker_chat_id.is_some(), "no worker was started: {ticket:?}");
    let worktree = ticket.worktree.as_ref().expect("a worktree");
    assert!(worktree.branch.starts_with("nia/NIA-1-"), "{worktree:?}");
    // The filled base branch is on the ledger row too, not only in memory.
    assert_eq!(
        core.bot.store().ticket(&ticket_id).unwrap().unwrap().project.base_branch,
        "main"
    );
}

/// A dispatch that fails every attempt stops at `waiting` after exactly the
/// allowed attempts, says why on the summary, and tells the Bot's main chat.
#[tokio::test]
async fn a_ticket_that_cannot_be_dispatched_waits_and_tells_the_main_chat_why() {
    let dir = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let core = open(dir.path());
    let bot_id = repo_bot(&core, dir.path(), repo.path()).await;
    let bot = core.bot.store().bot(&bot_id).unwrap().unwrap();
    let home = bot.home_chat_id.clone().expect("a main chat");
    let ticket_id = ledger_ticket(&core, &bot_id, "no-such-branch");

    let deps = deps(&core);
    for pass in 1..=3 {
        let started = nia_engine::bot::scheduler::dispatch_queued(&deps).await;
        assert!(started.is_empty(), "pass {pass} started {started:?}");
    }

    let ticket = core.bot.store().ticket(&ticket_id).unwrap().unwrap();
    // Three attempts, counted once each (not twice by dispatch and scheduler).
    assert_eq!(ticket.attempt, 3, "{ticket:?}");
    assert_eq!(ticket.status, nia_proto::bot::TicketStatus::Waiting);
    let need = ticket.need.as_ref().expect("a need for the inbox");
    assert_eq!(need.kind, nia_proto::bot::NeedKind::Unblock);
    assert!(need.note.contains("基分支"), "{}", need.note);
    assert!(need.question.as_deref().unwrap_or_default().contains("no-such-branch"), "{need:?}");

    // The board row carries the reason, so the Issues tab can show it.
    let summary = core
        .bot
        .store()
        .ticket_summaries(Some(&bot_id))
        .unwrap()
        .into_iter()
        .find(|summary| summary.id == ticket_id)
        .expect("the row");
    assert_eq!(summary.need_note.as_deref(), Some(need.note.as_str()));

    // The main chat was woken with the reason, not left with a silent "stuck".
    // (The Bot's home session is not running in this test, so the notice is
    // still sitting in the chat's queue.)
    let handle = core.doc_host.open(&home).unwrap();
    let mut heard = String::new();
    for entry in handle.doc().read_entries_shared().unwrap() {
        for part in &entry.parts {
            if let nia_doc::parts::MessagePart::Text { text, .. } = part {
                heard.push_str(text);
                heard.push('\n');
            }
        }
    }
    for item in handle.doc().read_queue().unwrap_or_default() {
        heard.push_str(&item.text);
        heard.push('\n');
    }
    assert!(
        heard.contains("[Issue 卡住]")
            && heard.contains(&ticket_id)
            && heard.contains("no-such-branch"),
        "the main chat was not told why {ticket_id} is stuck: {heard}"
    );
}

#[tokio::test]
async fn a_full_bot_leaves_the_next_ticket_queued_without_counting_a_failure() {
    let dir = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let core = open(dir.path());
    let bot_id = repo_bot(&core, dir.path(), repo.path()).await;
    let mut bot = core.bot.store().bot(&bot_id).unwrap().unwrap();
    bot.policy.max_concurrent_tickets = 1;
    core.bot.store().upsert_bot(&bot).unwrap();
    let first = ledger_ticket(&core, &bot_id, "main");
    let second = ledger_ticket(&core, &bot_id, "main");
    let started = nia_engine::bot::scheduler::dispatch_queued(&deps(&core)).await;
    assert_eq!(started, vec![first.clone()]);
    let queued = core.bot.store().ticket(&second).unwrap().unwrap();
    assert_eq!(queued.status, nia_proto::bot::TicketStatus::Todo);
    assert_eq!(queued.attempt, 0, "waiting for capacity is not a failed attempt");
    assert_eq!(core.bot.store().dispatch_count(&second).unwrap(), 0);
}

#[tokio::test]
async fn an_accepted_skill_reaches_only_the_next_dispatch_packet() {
    let dir = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let core = open(dir.path());
    let bot_id = repo_bot(&core, dir.path(), repo.path()).await;
    let candidate = nia_bot::skill::SkillCandidate {
        id: "skill-1".into(),
        bot_id: bot_id.clone(),
        name: "check-before-push".into(),
        text: "推送前先运行项目自己的检查命令，把失败日志和通过的检查名写进最终回复。".into(),
        evidence: vec!["ticket:NIA-1".into()],
        source_ticket: Some("NIA-1".into()),
        review: nia_bot::skill::SkillReview::Pending,
        created_at: chrono::Utc::now(),
    };
    assert!(core.bot.store().add_skill_candidate(&candidate).unwrap());
    assert!(core.bot.store().accept_skill_candidate("skill-1").unwrap().is_some());
    let ticket_id = ledger_ticket(&core, &bot_id, "main");
    let started = nia_engine::bot::scheduler::dispatch_queued(&deps(&core)).await;
    assert_eq!(started, vec![ticket_id.clone()]);
    let ticket = core.bot.store().ticket(&ticket_id).unwrap().unwrap();
    let chat = core.doc_host.open(ticket.worker_chat_id.as_deref().unwrap()).unwrap();
    let mut packet = chat.doc().read_entries_shared().unwrap().iter()
        .flat_map(|entry| entry.parts.iter())
        .filter_map(|part| match part {
            nia_doc::parts::MessagePart::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<String>();
    for item in chat.doc().read_queue().unwrap_or_default() {
        packet.push_str(&item.text);
    }
    assert!(packet.contains("check-before-push") && packet.contains("推送前先运行"), "{packet}");
    assert!(packet.contains("revision 1"), "{packet}");
    let events = core.bot.store().events(&ticket_id).unwrap();
    let dispatched = events.iter().find(|event| event.kind == "dispatched").unwrap();
    assert_eq!(dispatched.data["skills"][0]["name"], "check-before-push");
    assert_eq!(dispatched.data["skills"][0]["revision"], 1);
}
