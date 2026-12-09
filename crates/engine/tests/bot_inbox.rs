//! The worker asks a question: the ticket waits, the inbox says so, the
//! answer lets the worker finish.
#![cfg(unix)]

use std::sync::Arc;
use std::time::Duration;

use nia_doc::parts::MessagePart;
use nia_doc::commands::SessionCommandPayload;
use nia_engine::{default_registry, EngineCore, EngineProfile, HarnessId};
use nia_proto::UserInputAnswer;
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

/// The ticket's state, until it is one of `wanted` (or the wait runs out).
async fn status_of(rpc: &nia_rpc::RpcClient, ticket_id: &str, wanted: &[&str]) -> Value {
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
    panic!("the ticket never came to {wanted:?}; it is at {last}");
}

#[tokio::test]
async fn a_worker_question_waits_for_an_answer_and_then_finishes() {
    // The mock worker asks the person a question mid-run.
    unsafe { std::env::set_var("NIA_MOCK_QUESTION", "1") };

    let dir = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-b", "main"]);
    std::fs::write(repo.path().join("README.md"), "the repo\n").unwrap();
    git(repo.path(), &["add", "."]);
    git(repo.path(), &["commit", "-m", "first"]);

    let core = open(dir.path());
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
    let ticket: Value = person
        .call(
            "CreateTicket",
            json!({
                "botId": bot_id,
                "title": "Rewrite the sync",
                "brief": "The sync loses a row now and then.",
                "doneMeans": "The sync keeps every row.",
            }),
        )
        .await
        .unwrap();
    let ticket_id = ticket["id"].as_str().unwrap().to_owned();

    // The worker asks: the ticket waits, with the question on it.
    let ticket = status_of(&person, &ticket_id, &["waiting"]).await;
    assert_eq!(ticket["need"]["kind"].as_str(), Some("input"), "{ticket}");
    assert_eq!(
        ticket["need"]["question"].as_str(),
        Some("Which sync strategy should the rewrite use?"),
        "{ticket}"
    );
    assert_eq!(ticket["need"]["options"].as_array().map(Vec::len), Some(3));

    // The inbox knows about it too.
    let inbox: Value = person.call("ListBotInbox", json!({})).await.unwrap();
    let items = inbox.as_array().expect("a list").clone();
    assert!(
        items
            .iter()
            .any(|item| item["ticketId"].as_str() == Some(ticket_id.as_str())),
        "{items:?}"
    );

    // The worker is the one waiting: its chat holds the question.
    let worker = ticket["workerChatId"].as_str().expect("a worker").to_owned();
    let entries = core
        .doc_host
        .open(&worker)
        .unwrap()
        .doc()
        .read_entries_shared()
        .unwrap();
    let (request_id, question_id) = entries
        .iter()
        .flat_map(|entry| entry.parts.iter())
        .find_map(|part| match part {
            MessagePart::Input {
                request_id,
                questions,
                ..
            } => Some((request_id.clone(), questions.first()?.id.clone())),
            _ => None,
        })
        .expect("a question on the worker's chat");
    assert_eq!(question_id, "q-sync");

    // The answer lets the worker go on.
    core.doc_host
        .queue_command_with_transfers(
            &worker,
            SessionCommandPayload::RespondInput {
                request_id,
                answers: vec![UserInputAnswer {
                    question_id,
                    labels: vec!["Poll the doc host every 120ms".into()],
                }],
            },
            Vec::new(),
        )
        .unwrap();

    // And it finishes.
    let ticket = status_of(&person, &ticket_id, &["done"]).await;
    assert_eq!(ticket["status"].as_str(), Some("done"), "{ticket}");
}
