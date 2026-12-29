//! A Bot's projects start from the branch the repository really uses: the
//! repository's own default, not a guessed `main`, and a saved branch the
//! person can change when it is missing.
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

fn commit(dir: &std::path::Path, file: &str, text: &str, message: &str) {
    std::fs::write(dir.join(file), text).unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-m", message]);
}

fn repo_with_branch(dir: &std::path::Path, branch: &str) {
    git(dir, &["init", "-b", branch]);
    commit(dir, "README.md", "the repo\n", "first");
}

async fn project_rows(person: &nia_rpc::RpcClient, bot_id: &str) -> Vec<Value> {
    let reply: Value = person
        .call("ListBotProjects", json!({ "botId": bot_id }))
        .await
        .unwrap();
    reply.as_array().cloned().unwrap_or_default()
}

async fn wait_for_worktree(rpc: &nia_rpc::RpcClient, ticket_id: &str) -> Value {
    let mut last = Value::Null;
    for _ in 0..240 {
        let reply: Value = rpc
            .call("GetTicket", json!({ "ticketId": ticket_id }))
            .await
            .unwrap();
        let ticket = reply["ticket"].clone();
        last = ticket.clone();
        if ticket["workerChatId"].is_string() && ticket["worktree"]["path"].is_string() {
            return ticket;
        }
        let status = ticket["status"].as_str().unwrap_or_default();
        if status == "failed" || status == "cancelled" {
            panic!("the ticket ended {status}: {ticket}");
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("no worktree for {ticket_id}: {last}");
}

async fn spaces_and_worktrees(core: &EngineCore, repo: &std::path::Path, dir: &std::path::Path) {
    let worktrees = dir.join("worktrees");
    // The worktrees are the test's own, not the person's.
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
}

#[tokio::test]
async fn the_default_branch_is_the_repositorys_own() {
    let dir = tempfile::tempdir().unwrap();
    let core = open(dir.path());

    // Only master, no main anywhere.
    let master = tempfile::tempdir().unwrap();
    repo_with_branch(master.path(), "master");
    assert_eq!(
        core.repos.default_branch(master.path()).await.as_deref(),
        Some("master")
    );
    assert!(core.repos.branch_resolves(master.path(), "master").await);
    assert!(!core.repos.branch_resolves(master.path(), "main").await);

    // origin/HEAD points at another branch than the one checked out.
    let remote = tempfile::tempdir().unwrap();
    repo_with_branch(remote.path(), "master");
    git(remote.path(), &["checkout", "-b", "develop"]);
    commit(remote.path(), "README.md", "on develop\n", "second");
    git(remote.path(), &["checkout", "master"]);
    git(
        remote.path(),
        &["update-ref", "refs/remotes/origin/develop", "develop"],
    );
    git(
        remote.path(),
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/develop",
        ],
    );
    assert_eq!(
        core.repos.default_branch(remote.path()).await.as_deref(),
        Some("develop")
    );

    // Detached: no current branch, so a familiar local branch is chosen.
    let detached = tempfile::tempdir().unwrap();
    repo_with_branch(detached.path(), "master");
    git(detached.path(), &["checkout", "--detach", "HEAD"]);
    assert_eq!(
        core.repos.default_branch(detached.path()).await.as_deref(),
        Some("master")
    );

    // Detached with no familiar branch: nothing is guessed, not even main.
    let wip = tempfile::tempdir().unwrap();
    repo_with_branch(wip.path(), "wip");
    git(wip.path(), &["checkout", "--detach", "HEAD"]);
    assert_eq!(core.repos.default_branch(wip.path()).await, None);

    // Not a repository at all: nothing to guess.
    let plain = dir.path().join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    assert_eq!(core.repos.default_branch(&plain).await, None);
}

#[tokio::test]
async fn a_scanned_project_starts_from_the_real_default_branch() {
    let dir = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    repo_with_branch(repo.path(), "master");

    let core = open(dir.path());
    spaces_and_worktrees(&core, repo.path(), dir.path()).await;
    let person = memory_client(core.rpc_service());

    // A Bot with no bindings yet: the scanned space shows up with the
    // repository's branch, not main.
    let bot: Value = person
        .call(
            "CreateBot",
            json!({
                "name": "Repo keeper",
                "soul": "Keeps the tests green.",
                "harness": "mock",
                "policy": { "maxConcurrentTickets": 3 },
            }),
        )
        .await
        .unwrap();
    let bot_id = bot["id"].as_str().unwrap().to_owned();
    let rows = project_rows(&person, &bot_id).await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["spaceId"].as_str(), Some("space-1"));
    assert_eq!(rows[0]["baseBranch"].as_str(), Some("master"), "{rows:?}");
    assert_eq!(rows[0]["baseBranchValid"].as_bool(), Some(true));
    assert_eq!(rows[0]["detectedBaseBranch"].as_str(), Some("master"));
    assert_eq!(rows[0]["bound"].as_bool(), Some(false));
    assert!(
        rows[0]["branches"]
            .as_array()
            .unwrap()
            .iter()
            .any(|branch| branch.as_str() == Some("master")),
        "{rows:?}"
    );

    // A binding saved without a base branch gets the detected one.
    let created: Value = person
        .call(
            "CreateBot",
            json!({
                "name": "Second keeper",
                "soul": "x",
                "harness": "mock",
                "projects": [{
                    "spaceId": "space-1",
                    "alias": "repo",
                    "checkout": "worktree",
                }],
            }),
        )
        .await
        .unwrap();
    let second = created["id"].as_str().unwrap().to_owned();
    let fetched: Value = person
        .call("GetBot", json!({ "botId": second }))
        .await
        .unwrap();
    assert_eq!(
        fetched["projects"][0]["baseBranch"].as_str(),
        Some("master"),
        "{fetched}"
    );

    // Updating bindings without a base branch fills it the same way.
    person
        .call(
            "UpdateBot",
            json!({
                "botId": bot_id,
                "projects": [{
                    "spaceId": "space-1",
                    "alias": "repo",
                    "baseBranch": "",
                    "checkout": "worktree",
                }],
            }),
        )
        .await
        .unwrap();
    let fetched: Value = person
        .call("GetBot", json!({ "botId": bot_id }))
        .await
        .unwrap();
    assert_eq!(
        fetched["projects"][0]["baseBranch"].as_str(),
        Some("master"),
        "{fetched}"
    );
}

#[tokio::test]
async fn an_old_main_binding_says_what_is_missing_and_can_be_changed() {
    let dir = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    repo_with_branch(repo.path(), "master");

    let core = open(dir.path());
    spaces_and_worktrees(&core, repo.path(), dir.path()).await;
    let person = memory_client(core.rpc_service());

    // A ledger row from before the fix: base branch written as main.
    let bot: Value = person
        .call(
            "CreateBot",
            json!({
                "name": "Repo keeper",
                "soul": "Keeps the tests green.",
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
    let home = bot["homeChatId"].as_str().unwrap().to_owned();
    let agent = memory_client(agent_service(core.rpc_service(), home.clone()));

    // The list flags it as missing and names the branch the repo has.
    let rows = project_rows(&person, &bot_id).await;
    assert_eq!(rows[0]["baseBranch"].as_str(), Some("main"));
    assert_eq!(rows[0]["baseBranchValid"].as_bool(), Some(false), "{rows:?}");
    assert_eq!(rows[0]["detectedBaseBranch"].as_str(), Some("master"));
    assert!(
        rows[0]["branches"]
            .as_array()
            .unwrap()
            .iter()
            .any(|branch| branch.as_str() == Some("master")),
        "{rows:?}"
    );

    // Opening a ticket says which branch is missing, which ones exist, and
    // where to change it — not git's raw error.
    let _turn = bot_turn::user_turn(&core, &home, "Keep the tests green").await;
    let error = agent
        .call(
            "CreateTicket",
            json!({
                "botId": bot_id,
                "title": "Keep the tests green",
                "request": "Keep the tests green",
                "brief": "The suite fails.",
                "doneMeans": "The suite passes.",
            }),
        )
        .await
        .expect_err("a missing base branch is refused");
    let message = error.to_string();
    assert!(message.contains("main"), "{message}");
    assert!(message.contains("master"), "{message}");
    assert!(message.contains("Bot 设置"), "{message}");

    // The person changes it to the branch the repository has.
    person
        .call(
            "UpdateBot",
            json!({
                "botId": bot_id,
                "projects": [{
                    "spaceId": "space-1",
                    "alias": "repo",
                    "baseBranch": "master",
                    "checkout": "worktree",
                }],
            }),
        )
        .await
        .unwrap();
    let rows = project_rows(&person, &bot_id).await;
    assert_eq!(rows[0]["baseBranch"].as_str(), Some("master"));
    assert_eq!(rows[0]["baseBranchValid"].as_bool(), Some(true));

    // Now the ticket opens and its worktree is made from master.
    let ticket: Value = agent
        .call(
            "CreateTicket",
            json!({
                "botId": bot_id,
                "title": "Keep the tests green",
                "request": "Keep the tests green",
                "brief": "The suite fails.",
                "doneMeans": "The suite passes.",
            }),
        )
        .await
        .unwrap();
    let ticket_id = ticket["id"].as_str().unwrap().to_owned();
    let ticket = wait_for_worktree(&person, &ticket_id).await;
    let branch = ticket["worktree"]["branch"].as_str().unwrap();
    assert!(branch.starts_with("nia/NIA-"), "{branch}");
    let path = ticket["worktree"]["path"].as_str().unwrap();
    assert!(std::path::Path::new(path).join("README.md").exists());
}

#[tokio::test]
async fn a_changed_base_branch_is_where_the_new_worktree_starts() {
    let dir = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    repo_with_branch(repo.path(), "main");
    git(repo.path(), &["checkout", "-b", "release"]);
    commit(repo.path(), "release.txt", "on release\n", "release work");
    git(repo.path(), &["checkout", "main"]);

    let core = open(dir.path());
    spaces_and_worktrees(&core, repo.path(), dir.path()).await;
    let person = memory_client(core.rpc_service());

    let bot: Value = person
        .call(
            "CreateBot",
            json!({
                "name": "Repo keeper",
                "soul": "Keeps the tests green.",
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
    let home = bot["homeChatId"].as_str().unwrap().to_owned();
    let agent = memory_client(agent_service(core.rpc_service(), home.clone()));

    // The person edits the project's base branch to release.
    person
        .call(
            "UpdateBot",
            json!({
                "botId": bot_id,
                "projects": [{
                    "spaceId": "space-1",
                    "alias": "repo",
                    "baseBranch": "release",
                    "checkout": "worktree",
                }],
            }),
        )
        .await
        .unwrap();

    let _turn = bot_turn::user_turn(&core, &home, "Ship the release work").await;
    let ticket: Value = agent
        .call(
            "CreateTicket",
            json!({
                "botId": bot_id,
                "title": "Ship the release work",
                "request": "Ship the release work",
                "brief": "Work on release.",
                "doneMeans": "The work lands.",
            }),
        )
        .await
        .unwrap();
    let ticket_id = ticket["id"].as_str().unwrap().to_owned();
    let ticket = wait_for_worktree(&person, &ticket_id).await;
    let path = ticket["worktree"]["path"].as_str().unwrap();
    assert_eq!(
        std::fs::read_to_string(std::path::Path::new(path).join("release.txt")).unwrap(),
        "on release\n",
        "the worktree did not start from release"
    );
    // And the dispatch packet says which base branch it started from.
    let worker = ticket["workerChatId"].as_str().unwrap().to_owned();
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
    assert!(packet.contains("基分支 release"), "{packet}");
}

#[tokio::test]
async fn deleting_a_nia_project_removes_it_from_bot_projects() {
    let dir = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    repo_with_branch(repo.path(), "master");
    let docs_repo = tempfile::tempdir().unwrap();
    repo_with_branch(docs_repo.path(), "main");

    let core = open(dir.path());
    spaces_and_worktrees(&core, repo.path(), dir.path()).await;
    core.workspace
        .create_space(
            "space-2",
            &core.device_id,
            docs_repo.path().to_string_lossy().as_ref(),
            Some("docs".into()),
            true,
        )
        .unwrap();
    let person = memory_client(core.rpc_service());
    let bot: Value = person
        .call(
            "CreateBot",
            json!({
                "name": "Repo keeper",
                "soul": "Keeps both repositories tidy.",
                "harness": "mock",
                "projects": [
                    { "spaceId": "space-1", "alias": "repo", "baseBranch": "master", "checkout": "worktree" },
                    { "spaceId": "space-2", "alias": "docs", "baseBranch": "main", "checkout": "worktree" },
                ],
            }),
        )
        .await
        .unwrap();
    let bot_id = bot["id"].as_str().unwrap().to_owned();
    assert_eq!(project_rows(&person, &bot_id).await.len(), 2);

    // The person deletes the Nia project the way the app does.
    let _: Value = person
        .call("Mutate", json!({ "op": "deleteSpace", "spaceId": "space-1" }))
        .await
        .unwrap();

    // It is no longer offered to the Bot, and the stale alias/spaceId
    // binding is gone from the Bot's own row (and its synced mirror).
    let rows = project_rows(&person, &bot_id).await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["spaceId"].as_str(), Some("space-2"));
    let fetched: Value = person
        .call("GetBot", json!({ "botId": bot_id }))
        .await
        .unwrap();
    let bindings = fetched["projects"].as_array().unwrap();
    assert_eq!(bindings.len(), 1, "{fetched}");
    assert_eq!(bindings[0]["spaceId"].as_str(), Some("space-2"));
    let synced = core.workspace.read_synced_bots();
    let mirrored = synced
        .iter()
        .find(|row| row.bot.id == bot_id)
        .expect("the Bot row is mirrored");
    assert_eq!(mirrored.bot.projects.len(), 1, "{:?}", mirrored.bot.projects);
    assert_eq!(mirrored.bot.projects[0].space_id, "space-2");

    // Naming the deleted project no longer resolves.
    let error = person
        .call(
            "CreateTicket",
            json!({
                "botId": bot_id,
                "title": "Tidy the repo",
                "request": "Tidy the repo",
                "project": "repo",
            }),
        )
        .await
        .expect_err("a deleted project is not available");
    assert!(error.to_string().contains("docs"), "{error}");
}

#[tokio::test]
async fn a_bot_project_can_be_removed_by_hand() {
    let dir = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    repo_with_branch(repo.path(), "master");
    let docs_repo = tempfile::tempdir().unwrap();
    repo_with_branch(docs_repo.path(), "main");

    let core = open(dir.path());
    spaces_and_worktrees(&core, repo.path(), dir.path()).await;
    core.workspace
        .create_space(
            "space-2",
            &core.device_id,
            docs_repo.path().to_string_lossy().as_ref(),
            Some("docs".into()),
            true,
        )
        .unwrap();
    let person = memory_client(core.rpc_service());
    let bot: Value = person
        .call(
            "CreateBot",
            json!({
                "name": "Repo keeper",
                "soul": "Keeps both repositories tidy.",
                "harness": "mock",
                "projects": [
                    { "spaceId": "space-1", "alias": "repo", "baseBranch": "master", "checkout": "worktree" },
                ],
            }),
        )
        .await
        .unwrap();
    let bot_id = bot["id"].as_str().unwrap().to_owned();

    // Remove the bound project: the list and the binding both update.
    let rows: Value = person
        .call(
            "RemoveBotProject",
            json!({ "botId": bot_id, "spaceId": "space-1" }),
        )
        .await
        .unwrap();
    let rows = rows.as_array().cloned().unwrap_or_default();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["spaceId"].as_str(), Some("space-2"));
    let fetched: Value = person
        .call("GetBot", json!({ "botId": bot_id }))
        .await
        .unwrap();
    assert!(fetched["projects"].as_array().unwrap().is_empty(), "{fetched}");
    let error = person
        .call(
            "CreateTicket",
            json!({
                "botId": bot_id,
                "title": "Tidy the repo",
                "request": "Tidy the repo",
                "project": "repo",
            }),
        )
        .await
        .expect_err("a removed project is not available");
    assert!(error.to_string().contains("docs"), "{error}");

    // Binding the space again makes it available once more.
    person
        .call(
            "UpdateBot",
            json!({
                "botId": bot_id,
                "projects": [{
                    "spaceId": "space-1",
                    "alias": "repo",
                    "baseBranch": "master",
                    "checkout": "worktree",
                }],
            }),
        )
        .await
        .unwrap();
    let rows = project_rows(&person, &bot_id).await;
    let repo_row = rows
        .iter()
        .find(|row| row["spaceId"].as_str() == Some("space-1"))
        .unwrap_or_else(|| panic!("space-1 is listed again: {rows:?}"));
    assert_eq!(repo_row["bound"].as_bool(), Some(true));
    assert_eq!(repo_row["alias"].as_str(), Some("repo"));
}

/// 保存渠道时填的默认项目只要在 Bot 能选的项目池里（已绑定的项目或本机可见的
/// space，和 ListBotProjects 同一份），就不该被拒；不存在的项目仍然拒绝。
#[tokio::test]
async fn a_channel_default_project_may_name_any_visible_project() {
    let dir = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    repo_with_branch(repo.path(), "main");

    let core = open(dir.path());
    spaces_and_worktrees(&core, repo.path(), dir.path()).await;
    let person = memory_client(core.rpc_service());
    let bot: Value = person
        .call(
            "CreateBot",
            json!({
                "name": "Channel keeper",
                "soul": "x",
                "harness": "mock",
            }),
        )
        .await
        .unwrap();
    let bot_id = bot["id"].as_str().unwrap().to_owned();
    assert!(bot["projects"].as_array().unwrap().is_empty(), "{bot}");

    let save = |default_project: Value| {
        let person = &person;
        let bot_id = bot_id.clone();
        async move {
            person
                .call(
                    "UpsertBotChannel",
                    json!({
                        "botId": bot_id,
                        "id": "feishu-direct",
                        "channel": "feishu",
                        "tenantId": "",
                        "conversationId": "",
                        "appId": "",
                        "mode": "mention",
                        "enabled": true,
                        "allowedUsers": [],
                        "adminUsers": [],
                        "defaultProject": default_project,
                        "notifyProgress": true,
                        "notifyDelivery": true,
                    }),
                )
                .await
        }
    };

    // 未绑定的 space 别名：ListBotProjects 看得到，也要能保存。
    let saved = save(json!("repo")).await.unwrap();
    assert_eq!(saved["binding"]["defaultProject"].as_str(), Some("repo"), "{saved}");

    // space id 同样认。
    let saved = save(json!("space-1")).await.unwrap();
    assert_eq!(saved["binding"]["defaultProject"].as_str(), Some("space-1"), "{saved}");

    // 池子里没有的项目仍要拒绝，并且不覆盖已保存的值。
    let error = save(json!("no-such-project")).await.unwrap_err().to_string();
    assert!(error.contains("outside the Bot project allow-list"), "{error}");

    // 空白当作没填。
    let saved = save(json!("  ")).await.unwrap();
    assert!(saved["binding"]["defaultProject"].is_null(), "{saved}");

    let rows: Value = person
        .call("ListBotChannels", json!({ "botId": bot_id }))
        .await
        .unwrap();
    assert_eq!(rows.as_array().unwrap().len(), 1, "{rows}");
    assert_eq!(rows[0]["id"].as_str(), Some("feishu-direct"), "{rows}");
}
