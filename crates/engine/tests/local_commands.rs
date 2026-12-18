#![cfg(unix)]
//! Claude Code's own slash commands (`/reload-skills`, `/clear`, …) run in the
//! CLI itself: the turn is a `<synthetic>` assistant reply with no stream
//! deltas, and `/clear` also resets the conversation. Each must settle like a
//! normal turn — the reply lands in the transcript, the queued command ends,
//! the session returns to idle — and `/clear` must remember the new session.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use nia_doc::{
    CommandBasedOn, MessagePart, MessageRole, MessageStatus, SessionCommandEntry,
    SessionCommandPayload, SessionCommandStatus, SessionDoc,
};
use nia_engine::{EngineCore, HarnessRegistry};
use nia_proto::{AgentEvent, DoneStatus, HarnessId, RunRequest, SandboxLevel, SessionStatus};
use nia_harness::ClaudeHarness;

const VIEWER: &str = "viewer-device";

fn request(prompt: &str) -> RunRequest {
    RunRequest {
        mcp: None,
        prompt: prompt.into(),
        harness: Some(HarnessId::ClaudeCode),
        model: None,
        reasoning: None,
        model_options: Default::default(),
        cwd: "/tmp".into(),
        sandbox: SandboxLevel::WorkspaceWrite,
        auto_approve: true,
        access: Default::default(),
        plan: false,
        code_mode: false,
        nia_mcp_only: false,
        resume: None,
        attachments: vec![],
        worktree: None,
        env: Default::default(),
        extra_mcp: Vec::new(),
        system_instructions: None,
        disable_native_subagents: false,
    }
}

fn assemble(dir: &Path) -> EngineCore {
    let registry = Arc::new(HarnessRegistry::new());
    registry.register(Arc::new(ClaudeHarness::new().with_executable(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../harness/tests/fixtures/fake-claude.sh"),
    )));
    let core =
        EngineCore::assemble(dir, registry, HarnessId::ClaudeCode, None).unwrap();
    core.workspace.create_chat("c1", None, Some(&core.device_id), None, Some("/tmp".into())).unwrap();
    core.workspace.rename_chat("c1", "Local command").unwrap();
    core
}

fn queue_run(doc: &SessionDoc, id: &str, prompt: &str) {
    let now = chrono::Utc::now().timestamp_millis();
    let based_on = doc.read_entries().unwrap().last().map(|m| CommandBasedOn {
        turn_id: Some(m.id.clone()),
        frontier: None,
    });
    doc.queue_command(&SessionCommandEntry {
        id: id.into(),
        payload: SessionCommandPayload::Run {
            request: request(prompt),
            message_id: format!("{id}-msg"),
        },
        issued_by: VIEWER.into(),
        issued_at: now,
        based_on,
        expires_at: None,
        status: SessionCommandStatus::Pending,
        resolution: None,
    })
    .unwrap();
}

async fn wait_for<F>(mut predicate: F, what: &str)
where
    F: FnMut() -> bool,
{
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while !predicate() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
}

fn assistant_texts(core: &EngineCore) -> Vec<String> {
    core.doc_host
        .open("c1")
        .unwrap()
        .doc()
        .read_entries()
        .unwrap()
        .into_iter()
        .filter(|e| e.role == MessageRole::Assistant)
        .flat_map(|e| e.parts)
        .filter_map(|p| match p {
            MessagePart::Text { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

fn command_status(core: &EngineCore, id: &str) -> Option<SessionCommandStatus> {
    core.doc_host
        .open("c1")
        .unwrap()
        .doc()
        .read_commands()
        .unwrap()
        .into_iter()
        .find(|c| c.id == id)
        .map(|c| c.status)
}

#[tokio::test]
async fn a_local_slash_command_replies_and_settles_to_idle() {
    let dir = tempfile::tempdir().unwrap();
    let core = assemble(dir.path());
    let doc = core.doc_host.open("c1").unwrap();
    queue_run(doc.doc(), "cmd-reload", "scenario:local-reload");

    wait_for(
        || {
            assistant_texts(&core)
                .iter()
                .any(|t| t == "Reloaded skills: 76 skills available (none added or removed).")
        },
        "the local command's reply lands in the transcript",
    )
    .await;
    assert_eq!(
        command_status(&core, "cmd-reload"),
        Some(SessionCommandStatus::Applied),
        "the queued command settles"
    );
    wait_for(
        || {
            core.sessions
                .session_status("c1")
                .is_some_and(|s| s.status == SessionStatus::Idle)
        },
        "the session returns to idle",
    )
    .await;

    // The transcript ends with the assistant reply, not the user prompt alone.
    let entries = doc.doc().read_entries().unwrap();
    let last = entries.last().unwrap();
    assert_eq!(last.role, MessageRole::Assistant);
    assert_eq!(last.status, Some(MessageStatus::Complete));

    // One Done, Completed, carrying the CLI session id.
    let (journal, _) = core.sessions.subscribe("c1", 0).unwrap();
    let done: Vec<_> = journal
        .iter()
        .filter_map(|e| match &e.event {
            AgentEvent::Done {
                status, session_id, ..
            } => Some((*status, session_id.clone())),
            _ => None,
        })
        .collect();
    assert!(
        done.contains(&(DoneStatus::Completed, Some("sess-reload".to_string()))),
        "a Completed Done for the CLI session, got {done:?}"
    );
    core.shutdown().await;
}

#[tokio::test]
async fn clear_announces_itself_and_remembers_the_new_session() {
    let dir = tempfile::tempdir().unwrap();
    let core = assemble(dir.path());
    let doc = core.doc_host.open("c1").unwrap();
    queue_run(doc.doc(), "cmd-clear", "scenario:local-clear");

    wait_for(
        || assistant_texts(&core).iter().any(|t| t == "Context cleared."),
        "the clear notice lands in the transcript",
    )
    .await;
    assert_eq!(
        command_status(&core, "cmd-clear"),
        Some(SessionCommandStatus::Applied)
    );
    wait_for(
        || {
            core.sessions
                .session_status("c1")
                .is_some_and(|s| s.status == SessionStatus::Idle)
        },
        "the session returns to idle",
    )
    .await;

    let (journal, _) = core.sessions.subscribe("c1", 0).unwrap();
    let started: Vec<String> = journal
        .iter()
        .filter_map(|e| match &e.event {
            AgentEvent::SessionStarted { session_id, .. } => Some(session_id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        started,
        ["sess-before-clear", "sess-after-clear"],
        "the reset's new session starts fresh, not deduped"
    );
    let done: Vec<_> = journal
        .iter()
        .filter_map(|e| match &e.event {
            AgentEvent::Done {
                status, session_id, ..
            } => Some((*status, session_id.clone())),
            _ => None,
        })
        .collect();
    assert!(
        done.contains(&(DoneStatus::Completed, Some("sess-after-clear".to_string()))),
        "the Done names the new CLI session, got {done:?}"
    );
    core.shutdown().await;
}
