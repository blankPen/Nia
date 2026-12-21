//! Leases: a trigger that arrives twice, two schedulers at once, an engine
//! that was killed, and the worktrees nobody owns any more.
#![cfg(unix)]

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use nia_bot::NewTicket;
use nia_engine::bot::{BotDeps, scheduler, worktrees};
use nia_engine::{default_registry, EngineCore, EngineProfile, HarnessId};
use nia_rpc::RpcClient;
use nia_rpc::memory_client;
use serde_json::{Value, json};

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

fn git(dir: &Path, args: &[&str]) {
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

/// A repo with one commit, a space on it, and a Bot that works in it.
async fn setup(dir: &Path, repo: &Path) -> (EngineCore, String, String) {
    git(repo, &["init", "-b", "main"]);
    std::fs::write(repo.join("README.md"), "the repo\n").unwrap();
    git(repo, &["add", "."]);
    git(repo, &["commit", "-m", "first"]);

    let core = open(dir);
    // The worktrees are the test's own, not the person's.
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
    let bot_id = bot["id"].as_str().expect("a bot").to_owned();
    let home = bot["homeChatId"].as_str().expect("a main chat").to_owned();
    (core, bot_id, home)
}

/// The chats that are not the Bot's main chat: the workers.
fn workers(core: &EngineCore, home: &str) -> Vec<String> {
    core.workspace
        .read_chats()
        .unwrap_or_default()
        .into_iter()
        .map(|chat| chat.id)
        .filter(|id| id != home)
        .collect()
}

/// A ticket, opened straight in the ledger: the scheduler is only called
/// when the test says so.
fn open_ticket(core: &EngineCore, bot_id: &str, title: &str) -> String {
    let bot = core.bot.store().bot(bot_id).unwrap().unwrap();
    core.bot
        .store()
        .create_ticket(&NewTicket {
            bot_id: bot_id.to_string(),
            title: title.into(),
            branch_slug: String::new(),
            brief: "The test suite fails on a lost row.".into(),
            done_means: "The suite passes.".into(),
            request: "please".into(),
            project: bot.projects[0].clone(),
            requester: None,
            completion_policy: Default::default(),
        })
        .unwrap()
        .id
}

/// The ticket's state, until it is one of `wanted`.
async fn wait_status(
    rpc: &RpcClient,
    store: &nia_bot::BotStore,
    ticket_id: &str,
    wanted: &[&str],
) -> Value {
    for _ in 0..240 {
        let reply: Value = rpc
            .call("GetTicket", json!({ "ticketId": ticket_id }))
            .await
            .unwrap();
        let ticket = reply["ticket"].clone();
        let status = ticket["status"].as_str().unwrap_or_default().to_owned();
        if wanted.contains(&status.as_str()) {
            return ticket;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let events = store.events(ticket_id).unwrap_or_default();
    panic!("the ticket never came to {wanted:?}; its events: {events:?}");
}

#[tokio::test]
async fn a_repeated_trigger_makes_one_worker() {
    let dir = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let (core, bot_id, home) = setup(dir.path(), repo.path()).await;
    let ticket_id = open_ticket(&core, &bot_id, "Keep the tests green");
    let deps = deps(&core);

    let started = scheduler::dispatch_queued_for(&deps, "trigger-1").await;
    assert_eq!(started, vec![ticket_id.clone()], "the first trigger starts it");

    // The same trigger, delivered twice, is the same dispatch.
    let again = scheduler::dispatch_queued_for(&deps, "trigger-1").await;
    assert!(again.is_empty(), "the repeated trigger started {again:?}");

    // And the trigger itself, asked to dispatch the same ticket again, is
    // refused: the ticket is already claimed by that trigger.
    let repeated = nia_engine::bot::dispatch::dispatch_ticket_for(&deps, &ticket_id, "trigger-1")
        .await
        .expect("the dispatch answers");
    assert!(
        matches!(repeated, nia_engine::bot::dispatch::DispatchOutcome::Taken),
        "the repeated trigger took the ticket again: {repeated:?}"
    );

    let store = core.bot.store();
    assert_eq!(
        store.dispatch_count(&ticket_id).unwrap(),
        1,
        "the ticket has one attempt"
    );
    assert_eq!(
        store.dispatches_for_ticket(&ticket_id).unwrap().len(),
        1,
        "the ticket has one dispatch"
    );
    // One worker, not two.
    let workers = workers(&core, &home);
    assert_eq!(workers.len(), 1, "one worker: {workers:?}");
}

#[tokio::test]
async fn a_nudged_worker_is_not_dispatched_again() {
    let dir = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let (core, bot_id, home) = setup(dir.path(), repo.path()).await;
    let ticket_id = open_ticket(&core, &bot_id, "Keep the tests green");
    let deps = deps(&core);
    let store = core.bot.store();

    // Worker A is on it: claimed, attached, and its lease is alive.
    let lease = store
        .claim_ticket(&ticket_id, "trigger-1", core.bot.owner(), Duration::from_secs(90))
        .unwrap()
        .expect("the ticket is claimable");
    store
        .attach_worker(&lease.attempt_key, "chat-a", Duration::from_secs(90))
        .unwrap();
    // Its turn was interrupted — the engine's own progress nudge aborts a
    // turn the same way a person stopping the chat does — and the ticket is
    // back in todo while A carries on.
    store
        .set_ticket_status(&ticket_id, nia_bot::TicketStatus::Todo, None, "worker")
        .unwrap();

    // A scheduler pass now. The live lease is what says A is still there:
    // the ticket must not be dispatched to a second worker.
    let started = scheduler::dispatch_queued_for(&deps, "trigger-2").await;
    assert!(started.is_empty(), "a second worker was started: {started:?}");
    assert_eq!(
        store.dispatch_count(&ticket_id).unwrap(),
        1,
        "the ticket has one attempt"
    );
    assert!(workers(&core, &home).is_empty(), "no worker chat was made");
    // A is still there: its lease still answers a heartbeat.
    assert!(
        store.heartbeat(&lease.attempt_key, Duration::from_secs(90)).unwrap(),
        "worker A's lease is still alive"
    );
}

#[tokio::test]
async fn the_same_trigger_opens_one_ticket_and_one_worker() {
    let dir = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let (core, bot_id, home) = setup(dir.path(), repo.path()).await;
    let person = memory_client(core.rpc_service());

    // The same external event arrives twice: two CreateTicket calls carrying
    // one event id.
    let mut ids = Vec::new();
    for _ in 0..2 {
        let ticket: Value = person
            .call(
                "CreateTicket",
                json!({
                    "botId": bot_id,
                    "title": "Keep the tests green",
                    "brief": "The test suite fails on a lost row.",
                    "doneMeans": "The suite passes.",
                    "request": "please keep the tests green",
                    "eventId": "evt-42",
                }),
            )
            .await
            .unwrap();
        ids.push(ticket["id"].as_str().expect("a ticket").to_owned());
    }
    assert_eq!(ids[0], ids[1], "the same trigger opens the same ticket");

    let store = core.bot.store();
    assert_eq!(store.all_tickets().unwrap().len(), 1, "one ticket in the ledger");
    assert_eq!(
        store
            .ticket_for_trigger(&bot_id, "evt-42")
            .unwrap()
            .expect("the trigger is remembered")
            .id,
        ids[0]
    );

    // One worker for it.
    wait_status(&person, store, &ids[0], &["done"]).await;
    let workers = workers(&core, &home);
    assert_eq!(workers.len(), 1, "one worker: {workers:?}");
}

#[tokio::test]
async fn two_schedulers_at_once_make_one_worker() {
    let dir = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let (core, bot_id, home) = setup(dir.path(), repo.path()).await;
    let ticket_id = open_ticket(&core, &bot_id, "Keep the tests green");
    let deps = deps(&core);

    // Two schedulers reach for the same queue at the same moment.
    let (left, right) = tokio::join!(
        scheduler::dispatch_queued_for(&deps, "trigger-a"),
        scheduler::dispatch_queued_for(&deps, "trigger-b"),
    );
    let started = left.len() + right.len();
    assert_eq!(started, 1, "one of them took the ticket: {left:?} {right:?}");
    assert_eq!(
        core.bot.store().dispatch_count(&ticket_id).unwrap(),
        1,
        "the ticket has one attempt"
    );
    let workers = workers(&core, &home);
    assert_eq!(workers.len(), 1, "one worker: {workers:?}");
}

#[tokio::test]
async fn a_restart_requeues_a_ticket_whose_worker_never_ran() {
    let dir = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let (core, bot_id, _home) = setup(dir.path(), repo.path()).await;
    let ticket_id = open_ticket(&core, &bot_id, "Keep the tests green");

    // The engine takes the ticket and is killed before the worker exists.
    let lease = core
        .bot
        .store()
        .claim_ticket(
            &ticket_id,
            "trigger-1",
            &core.bot.owner(),
            Duration::from_secs(90),
        )
        .unwrap()
        .expect("the claim");
    assert_eq!(lease.worker_chat_id, None);
    // The engine process is gone. The test runs both engines in one process,
    // so the death is said out loud: the holder's process id points at
    // nothing.
    core.bot
        .store()
        .register_owner(&core.bot.owner(), 999_999)
        .unwrap();
    drop(core);

    // The engine comes back.
    let core = open(dir.path());
    let ticket = core.bot.store().ticket(&ticket_id).unwrap().unwrap();
    assert_eq!(
        ticket.status,
        nia_bot::TicketStatus::Todo,
        "the ticket is queued again: {ticket:?}"
    );
    assert_eq!(ticket.attempt, 1, "the lost attempt counts as one");
}

#[tokio::test]
async fn a_restart_waits_when_the_worker_may_still_be_running() {
    let dir = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let (core, bot_id, _home) = setup(dir.path(), repo.path()).await;
    let ticket_id = open_ticket(&core, &bot_id, "Keep the tests green");

    // The worker exists; the engine is killed while it runs.
    let lease = core
        .bot
        .store()
        .claim_ticket(
            &ticket_id,
            "trigger-1",
            &core.bot.owner(),
            Duration::from_secs(90),
        )
        .unwrap()
        .expect("the claim");
    core.bot
        .store()
        .attach_worker(&lease.attempt_key, "chat-dead", Duration::from_secs(90))
        .unwrap();
    // The engine process is gone — see the other restart test.
    core.bot
        .store()
        .register_owner(&core.bot.owner(), 999_999)
        .unwrap();
    drop(core);

    // The engine comes back.
    let core = open(dir.path());
    let ticket = core.bot.store().ticket(&ticket_id).unwrap().unwrap();
    assert_eq!(
        ticket.status,
        nia_bot::TicketStatus::Waiting,
        "the ticket waits for a person: {ticket:?}"
    );
    let need = ticket.need.expect("the ticket says what it waits for");
    assert_eq!(need.kind, nia_bot::NeedKind::Unblock);
    assert!(
        need.note.contains("chat-dead"),
        "the note names the session: {}",
        need.note
    );
}

#[tokio::test]
async fn an_orphan_worktree_is_listed_and_cleaned() {
    let dir = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let (core, bot_id, _home) = setup(dir.path(), repo.path()).await;
    let ticket_id = open_ticket(&core, &bot_id, "Keep the tests green");
    let deps = deps(&core);
    let rpc = memory_client(core.rpc_service());

    // The ticket runs and finishes: its worktree is left behind.
    let started = scheduler::dispatch_queued_for(&deps, "trigger-1").await;
    assert_eq!(started, vec![ticket_id.clone()]);
    let ticket = wait_status(&rpc, core.bot.store(), &ticket_id, &["done"]).await;
    let path = ticket["worktree"]["path"].as_str().expect("a worktree").to_owned();
    assert!(Path::new(&path).exists(), "the worktree is there: {path}");

    // Nobody owns it any more.
    let orphans = worktrees::list(&deps).await;
    assert_eq!(orphans.len(), 1, "one orphan: {orphans:?}");
    assert_eq!(orphans[0].reason, worktrees::OrphanReason::TicketGone);

    // Cleaning it up is safe: it is clean and it carries no commits.
    let dry = worktrees::cleanup(&deps, true).await;
    assert_eq!(dry.removed.len(), 1, "dry run: {dry:?}");
    assert!(dry.kept.is_empty(), "nothing was held back: {dry:?}");
    assert!(Path::new(&path).exists(), "the dry run removed nothing");

    let report = worktrees::cleanup(&deps, false).await;
    assert_eq!(report.removed.len(), 1, "cleaned: {report:?}");
    assert!(!Path::new(&path).exists(), "the worktree is gone: {path}");
    assert!(
        worktrees::list(&deps).await.is_empty(),
        "the orphan is gone from the list"
    );
}

#[tokio::test]
async fn a_worktree_with_work_in_it_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let (core, bot_id, _home) = setup(dir.path(), repo.path()).await;
    let ticket_id = open_ticket(&core, &bot_id, "Keep the tests green");
    let deps = deps(&core);
    let rpc = memory_client(core.rpc_service());

    let started = scheduler::dispatch_queued_for(&deps, "trigger-1").await;
    assert_eq!(started, vec![ticket_id.clone()]);
    let ticket = wait_status(&rpc, core.bot.store(), &ticket_id, &["done"]).await;
    let path = ticket["worktree"]["path"].as_str().expect("a worktree").to_owned();

    // Somebody left a file in the worktree.
    std::fs::write(Path::new(&path).join("notes.md"), "half done\n").unwrap();

    let report = worktrees::cleanup(&deps, false).await;
    assert!(report.removed.is_empty(), "nothing was removed: {report:?}");
    assert_eq!(report.kept.len(), 1, "it was held back: {report:?}");
    assert!(Path::new(&path).exists(), "the worktree is still there");
}
