//! A before-delivery failure retries in the same worker session: same chat,
//! same worktree, same branch; no second worker is created.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures::{StreamExt, stream::BoxStream};
use nia_bot::NewTicket;
use nia_engine::bot::{BotDeps, scheduler};
use nia_engine::{default_registry, EngineCore, EngineProfile, HarnessId};
use nia_harness::{Harness, HarnessError, RunControls};
use nia_proto::bot::{TicketCompletionPolicy, TicketResult};
use nia_proto::{
    AgentEvent, DoneStatus, Model, ReasoningLevel, RunRequest, SteeringMode, ToolCall,
};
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

fn git(dir: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "Nia")
        .env("GIT_AUTHOR_EMAIL", "nia@example.com")
        .env("GIT_COMMITTER_NAME", "Nia")
        .env("GIT_COMMITTER_EMAIL", "nia@example.com")
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn packet_cwd(prompt: &str) -> String {
    const MARKER: &str = "工作目录 `";
    let start = prompt.find(MARKER).expect("the packet names the cwd") + MARKER.len();
    let rest = &prompt[start..];
    let end = rest.find('`').expect("the cwd closes");
    rest[..end].to_owned()
}

fn delayed(
    events: Vec<Result<AgentEvent, HarnessError>>,
) -> BoxStream<'static, Result<AgentEvent, HarnessError>> {
    futures::stream::iter(events)
        .then(|event| async move {
            tokio::time::sleep(Duration::from_millis(30)).await;
            event
        })
        .boxed()
}

/// First worker turn ends with a summary but no changed files, so
/// before-delivery fails. The continuation turn edits a file in the same
/// worktree and ends again with the PR evidence still on the ticket.
struct StageHarness {
    original: Arc<dyn Harness>,
    prompts: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl Harness for StageHarness {
    fn id(&self) -> HarnessId {
        HarnessId::Mock
    }
    fn display_name(&self) -> &str {
        "Stage"
    }
    fn supports_steering(&self) -> bool {
        true
    }
    fn steering_mode(&self) -> SteeringMode {
        SteeringMode::StepBoundary
    }
    fn reasoning_levels(&self) -> &[ReasoningLevel] {
        &[ReasoningLevel::Medium]
    }
    async fn models(&self) -> Result<Vec<Model>, HarnessError> {
        Ok(vec![])
    }
    async fn run(
        &self,
        request: RunRequest,
        controls: RunControls,
    ) -> Result<BoxStream<'static, Result<AgentEvent, HarnessError>>, HarnessError> {
        if request.prompt.starts_with("Issue：") {
            self.prompts.lock().unwrap().push(request.prompt);
            return Ok(delayed(vec![
                Ok(AgentEvent::TextDelta {
                    text: "第一轮先给了结论，但没有落在工作区里的改动。".into(),
                }),
                Ok(AgentEvent::Done {
                    status: DoneStatus::Completed,
                    result: None,
                    error: None,
                    session_id: None,
                }),
            ]));
        }
        if request.prompt.starts_with("[Issue 续作] ") {
            self.prompts.lock().unwrap().push(request.prompt.clone());
            let path = format!("{}/src/lib.rs", packet_cwd(&request.prompt));
            return Ok(delayed(vec![
                Ok(AgentEvent::ToolCall {
                    id: "edit-1".into(),
                    call: ToolCall::EditFile {
                        path,
                        old_string: None,
                        new_string: None,
                    },
                }),
                Ok(AgentEvent::ToolResult {
                    id: "edit-1".into(),
                    is_error: false,
                    output: None,
                    diff: None,
                    preview_paths: Vec::new(),
                    image_payloads: Vec::new(),
                    exit_code: None,
                }),
                Ok(AgentEvent::TextDelta {
                    text: "已补齐改动，PR 仍然有效。".into(),
                }),
                Ok(AgentEvent::Done {
                    status: DoneStatus::Completed,
                    result: None,
                    error: None,
                    session_id: None,
                }),
            ]));
        }
        self.original.run(request, controls).await
    }
}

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
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let events = store.events(ticket_id).unwrap_or_default();
    panic!("the ticket never came to {wanted:?}; its events: {events:?}");
}

#[tokio::test]
async fn a_before_delivery_failure_continues_in_the_same_worker_and_closes() {
    let dir = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-b", "main"]);
    std::fs::create_dir_all(repo.path().join("src")).unwrap();
    std::fs::write(
        repo.path().join("src/lib.rs"),
        "pub fn answer() -> u32 { 1 }\n",
    )
    .unwrap();
    std::fs::write(repo.path().join("README.md"), "the repo\n").unwrap();
    git(repo.path(), &["add", "."]);
    git(repo.path(), &["commit", "-m", "first"]);

    let core = open(dir.path());
    let prompts = Arc::new(Mutex::new(Vec::new()));
    core.registry.register(Arc::new(StageHarness {
        original: core.registry.resolve(HarnessId::Mock).unwrap(),
        prompts: prompts.clone(),
    }));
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
    let bot_id = bot["id"].as_str().expect("a bot").to_owned();
    let home = bot["homeChatId"].as_str().expect("a main chat").to_owned();
    let stored = core.bot.store().bot(&bot_id).unwrap().unwrap();
    let ticket = core
        .bot
        .store()
        .create_ticket(&NewTicket {
            bot_id: bot_id.clone(),
            title: "交付失败后在原会话续作".into(),
            branch_slug: "continue-delivery".into(),
            brief: "补齐交付证据".into(),
            done_means: "改动和 PR 齐备".into(),
            request: "continue in the same worker".into(),
            project: stored.projects[0].clone(),
            requester: None,
            completion_policy: TicketCompletionPolicy::PullRequestCreated,
        })
        .unwrap();
    let ticket_id = ticket.id.clone();
    // The PR was already observed for this ticket: the first worker turn only
    // misses changed files in its before-delivery evidence.
    core.bot
        .store()
        .record_result(
            &ticket_id,
            &TicketResult {
                pull_request: Some("https://github.com/blankPen/Nia/pull/7".into()),
                ..Default::default()
            },
            "provider",
        )
        .unwrap();

    let deps = deps(&core);
    let started = scheduler::dispatch_queued_for(&deps, "trigger-1").await;
    assert_eq!(started, vec![ticket_id.clone()]);

    let ticket = wait_status(&person, core.bot.store(), &ticket_id, &["done"]).await;
    let worker_chat = ticket["workerChatId"].as_str().expect("a worker chat").to_owned();
    let worktree_path = ticket["worktree"]["path"]
        .as_str()
        .expect("a worktree")
        .to_owned();
    let branch = ticket["worktree"]["branch"]
        .as_str()
        .expect("a branch")
        .to_owned();
    assert!(branch.starts_with("nia/NIA-1-"), "{branch}");
    assert_eq!(ticket["result"]["changedFiles"], json!(["src/lib.rs"]), "{ticket}");
    assert_eq!(
        ticket["result"]["pullRequest"],
        "https://github.com/blankPen/Nia/pull/7",
        "{ticket}"
    );
    // One failure was recorded before the continuation closed the ticket.
    assert_eq!(ticket["attempt"], 1, "{ticket}");

    // Still exactly one worker chat: the retry reused the original one. The
    // Bot's dedicated Channel session is not a worker.
    let channel_chat = core
        .bot
        .store()
        .channel_session_for_bot(&bot_id)
        .unwrap()
        .map(|session| session.chat_id);
    let workers: Vec<String> = core
        .workspace
        .read_chats()
        .unwrap()
        .into_iter()
        .map(|chat| chat.id)
        .filter(|id| id != &home && Some(id) != channel_chat.as_ref())
        .collect();
    assert_eq!(workers, vec![worker_chat.clone()], "a second worker chat was made");
    // Still exactly one worktree and one task branch.
    let worktree_entries: Vec<PathBuf> = std::fs::read_dir(&worktrees)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    let worktree_parent = Path::new(&worktree_path).parent().expect("worktree has a parent");
    assert_eq!(worktree_entries, vec![worktree_parent.to_path_buf()]);
    let mut branches = git(repo.path(), &["branch", "--format=%(refname:short)"])
        .lines()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    branches.sort();
    let mut expected = vec!["main".to_owned(), branch.clone()];
    expected.sort();
    assert_eq!(branches, expected, "a second branch was created");

    // Two dispatches on the same chat; the second one was a continuation.
    let dispatches = core.bot.store().dispatches_for_ticket(&ticket_id).unwrap();
    assert_eq!(dispatches.len(), 2, "{dispatches:?}");
    for dispatch in &dispatches {
        assert_eq!(dispatch.worker_chat_id.as_deref(), Some(worker_chat.as_str()));
    }
    let events = core.bot.store().events(&ticket_id).unwrap();
    let dispatched: Vec<_> = events
        .iter()
        .filter(|event| event.kind == "dispatched")
        .collect();
    assert_eq!(dispatched.len(), 2, "{events:?}");
    assert_eq!(dispatched[0].data["chatId"], worker_chat);
    assert_eq!(dispatched[1].data["chatId"], worker_chat);
    assert_eq!(dispatched[1].data["continued"], true);
    assert_eq!(dispatched[1].data["worktree"], worktree_path);
    assert_eq!(dispatched[1].data["branch"], branch);

    // The worker received a correction packet in the same session naming the
    // failed evidence and telling it to continue here, not start over.
    let prompts = prompts.lock().unwrap().clone();
    assert_eq!(prompts.len(), 2, "{prompts:?}");
    assert!(prompts[0].starts_with("Issue："), "{}", prompts[0]);
    assert!(prompts[1].starts_with("[Issue 续作] "), "{}", prompts[1]);
    assert!(prompts[1].contains("missing changed files"), "{}", prompts[1]);
    assert!(prompts[1].contains("下一步："), "{}", prompts[1]);
    assert!(!prompts[1].contains("不要新开会话"), "{}", prompts[1]);
    assert!(prompts[1].contains(&branch), "{}", prompts[1]);
    assert!(prompts[1].contains(&worktree_path), "{}", prompts[1]);
}
