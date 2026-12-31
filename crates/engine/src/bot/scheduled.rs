//! Scheduled tasks: a person's periodic agent runs.
//!
//! The supervisor ticks every 30 seconds and asks the ledger which enabled
//! tasks are due and have nothing in flight. A due task gets a run: one
//! dedicated chat (never the Bot's main chat, never a ticket worker), an
//! engine-originated instruction carrying the task's natural-language prompt,
//! and a watcher that records the agent's final answer as the run's result.
//! Every run is a row in history with its status and a link to its chat.
//!
//! Manual "run now" and cancellation use the same path; scheduled runs
//! advance the task's next slot first so a failed start never spins on the
//! same slot.

use std::time::Duration;

use std::path::Path;

use chrono::{DateTime, Utc};
use nia_bot::{NewScheduledRun, NewScheduledTask, ScheduledTaskPatch};
use nia_proto::agent::{AccessMode, DoneStatus, SandboxLevel};
use nia_proto::bot::{
    ScheduledRunStatus, ScheduledTask, ScheduledTaskRun, ScheduledThreadMode, ScheduledWorkspace,
};
use nia_proto::{AgentEvent, ChatConfig};
use crate::repos::BranchName;
use tokio::sync::broadcast;

use crate::EngineError;
use crate::JournaledEvent;
use crate::bot::BotDeps;

const INTERRUPT_GRACE: Duration = Duration::from_secs(120);
const HELD_FALLBACK_GRACE: Duration = Duration::from_secs(15);
const TICKER: Duration = Duration::from_secs(10);
const MAX_SUMMARY_CHARS: usize = 8000;

/// Check every enabled task once and start whatever is due.
pub async fn tick(deps: &BotDeps) {
    let store = deps.bot.store();
    let Ok(due) = store.due_scheduled_tasks(Utc::now()) else {
        return;
    };
    for task in due {
        let now = Utc::now();
        let slot = task.next_run_at;
        let next = task.schedule.next_after(now);
        // Advance before starting: a start that fails (or an engine that
        // crashes mid-start) still consumed its slot instead of spinning.
        if let Err(error) = store.advance_scheduled_task(&task.id, next) {
            tracing::warn!(target: "nia::scheduled", task = %task.id, %error, "could not advance scheduled task");
        }
        if let Err(error) = start_run(deps, &task, "schedule", slot).await {
            tracing::warn!(target: "nia::scheduled", task = %task.id, %error, "scheduled run failed to start");
        }
        deps.bot.notify();
    }
}

/// Run a task now, bypassing its schedule (and leaving the next slot alone).
pub async fn run_now(deps: &BotDeps, task_id: &str) -> Result<ScheduledTaskRun, EngineError> {
    let store = deps.bot.store();
    let task = store
        .scheduled_task(task_id)
        .map_err(|error| EngineError::Other(error.to_string()))?
        .ok_or_else(|| EngineError::Other(format!("no such scheduled task: {task_id}")))?;
    let run = start_run(deps, &task, "manual", None).await?;
    deps.bot.notify();
    Ok(run)
}

/// Stop a run: interrupt its chat and mark it cancelled. Idempotent.
pub async fn cancel_run(deps: &BotDeps, run_id: &str) -> Result<ScheduledTaskRun, EngineError> {
    let store = deps.bot.store();
    let run = store
        .scheduled_run(run_id)
        .map_err(|error| EngineError::Other(error.to_string()))?
        .ok_or_else(|| EngineError::Other(format!("no such scheduled run: {run_id}")))?;
    if run.status.is_running() {
        if let Some(chat_id) = run.chat_id.as_deref() {
            let _ = deps.sessions.interrupt(chat_id).await;
        }
        store
            .finish_scheduled_run(run_id, ScheduledRunStatus::Cancelled, None, Some("已手动取消"))
            .map_err(|error| EngineError::Other(error.to_string()))?;
        deps.bot.notify();
    }
    store
        .scheduled_run(run_id)
        .map_err(|error| EngineError::Other(error.to_string()))?
        .ok_or_else(|| EngineError::Other(format!("no such scheduled run: {run_id}")))
}

fn record_failed_start(
    deps: &BotDeps,
    task_id: &str,
    trigger: &str,
    scheduled_for: Option<DateTime<Utc>>,
    reason: &str,
) {
    let store = deps.bot.store();
    if let Ok(run) = store.start_scheduled_run(&NewScheduledRun {
        task_id: task_id.to_owned(),
        trigger: trigger.to_owned(),
        chat_id: None,
        scheduled_for,
    }) {
        let _ = store.finish_scheduled_run(
            &run.id,
            ScheduledRunStatus::Failed,
            None,
            Some(reason),
        );
        deps.bot.notify();
        notify_result_tip(deps, &run.id);
    }
}

/// Start one run: create (or reuse) its chat, record the run, queue the
/// instruction and spawn the watcher.
pub async fn start_run(
    deps: &BotDeps,
    task: &ScheduledTask,
    trigger: &str,
    scheduled_for: Option<DateTime<Utc>>,
) -> Result<ScheduledTaskRun, EngineError> {
    start_run_with_prompt(deps, task, trigger, scheduled_for, None).await
}

/// Like [`start_run`], but with a rendered instruction (webhook placeholders
/// already substituted) instead of the task's raw prompt.
pub async fn start_run_with_prompt(
    deps: &BotDeps,
    task: &ScheduledTask,
    trigger: &str,
    scheduled_for: Option<DateTime<Utc>>,
    prompt_override: Option<&str>,
) -> Result<ScheduledTaskRun, EngineError> {
    let store = deps.bot.store();
    if store
        .scheduled_task_running(&task.id)
        .map_err(|error| EngineError::Other(error.to_string()))?
    {
        return Err(EngineError::Other("该定时任务已有一次运行在进行中".into()));
    }
    let spaces = deps.workspace.read_spaces().unwrap_or_default();
    let local_device = deps.doc_host.device_id().to_string();
    let target_device = task
        .device_id
        .clone()
        .filter(|id| !id.is_empty())
        .unwrap_or_else(|| local_device.clone());
    let on_local_device = target_device == local_device;
    let (space_id, base_cwd) = match task.project_space_id.as_deref() {
        Some(space_id) => match spaces.iter().find(|space| space.id == space_id) {
            Some(space) => (Some(space_id.to_owned()), space.path.clone()),
            None => {
                let reason = "绑定的项目已不存在，请编辑任务重新选择项目";
                record_failed_start(deps, &task.id, trigger, scheduled_for, reason);
                return Err(EngineError::Other(reason.into()));
            }
        },
        None => {
            let folder = deps
                .bot
                .root()
                .parent()
                .map(|root| root.join("scheduled").join(&task.id))
                .unwrap_or_else(|| std::env::temp_dir().join("nia-scheduled").join(&task.id));
            std::fs::create_dir_all(&folder)?;
            (None, folder.to_string_lossy().into_owned())
        }
    };
    let has_project = space_id.is_some();
    let mut cwd = base_cwd.clone();
    if has_project {
        match &task.workspace {
            ScheduledWorkspace::Root => {}
            ScheduledWorkspace::ExistingWorktree { worktree_path } => {
                let path = worktree_path.trim();
                if path.is_empty() || !Path::new(path).is_dir() {
                    let reason = format!("指定的 worktree 目录不存在：{path}");
                    record_failed_start(deps, &task.id, trigger, scheduled_for, &reason);
                    return Err(EngineError::Other(reason));
                }
                cwd = path.to_owned();
            }
            ScheduledWorkspace::Worktree { base_ref, start_from_origin } => {
                if on_local_device {
                    match create_run_worktree(deps, &base_cwd, &task.name, base_ref, *start_from_origin)
                        .await
                    {
                        Ok(path) => cwd = path,
                        Err(error) => {
                            let reason = format!("无法创建 worktree：{error}");
                            record_failed_start(deps, &task.id, trigger, scheduled_for, &reason);
                            return Err(EngineError::Other(reason));
                        }
                    }
                } else {
                    // Worktrees are cut on the engine's machine; a task on a
                    // paired device works in that device's project checkout.
                    tracing::warn!(
                        target: "nia::scheduled",
                        task = %task.id,
                        device = %target_device,
                        "worktree mode on a remote device falls back to the project checkout"
                    );
                }
            }
        }
    }

    let config = task.model.as_ref().map(|selection| ChatConfig {
        harness: selection.harness,
        model: Some(selection.model.clone()),
        reasoning: None,
        model_options: Default::default(),
        sandbox: SandboxLevel::WorkspaceWrite,
        access: AccessMode::FullAccess,
        plan: false,
    });
    // Continue / FreshSession reuse the task's thread when it still exists;
    // everything else (or a vanished thread) opens a new one.
    let mut reused_chat = None;
    if task.thread_mode != ScheduledThreadMode::NewThread
        && let Some(existing) = task.chat_id.as_deref()
        && let Some(chat) = deps.workspace.chat(existing)?
    {
        reused_chat = Some(chat);
    }
    let reused = reused_chat.is_some();
    let chat_id = match &reused_chat {
        Some(chat) => {
            if let Some(chat_cwd) = chat.cwd.clone().filter(|cwd| !cwd.is_empty()) {
                cwd = chat_cwd;
            }
            chat.id.clone()
        }
        None => uuid::Uuid::new_v4().to_string(),
    };
    if reused {
        if let Some(config) = &config {
            let _ = deps.workspace.set_chat_config(&chat_id, config);
        }
        if task.thread_mode == ScheduledThreadMode::FreshSession {
            // Empty session id is the "do not resume" tombstone: the next
            // turn opens a new agent session inside the same thread.
            deps.workspace.set_chat_harness_session(&chat_id, "", &cwd, None);
        }
    } else {
        deps.workspace.create_chat_hosted(
            &chat_id,
            space_id.as_deref(),
            if space_id.is_none() { Some(target_device.as_str()) } else { None },
            None,
            config,
            Some(cwd.clone()),
            None,
            None,
        )?;
    }
    // Subscribe before anything is queued, so a fast first turn cannot land
    // before the watcher is listening. A reused thread starts from its tail:
    // older events belong to previous runs.
    let after_seq = if reused {
        deps.sessions.latest_event_seq(&chat_id).unwrap_or(0)
    } else {
        0
    };
    let subscription = match deps.sessions.subscribe(&chat_id, after_seq) {
        Ok(subscription) => subscription,
        Err(error) => {
            if !reused {
                let _ = deps.workspace.delete_chat(&chat_id);
            }
            return Err(error);
        }
    };
    let run = match store.start_scheduled_run(&NewScheduledRun {
        task_id: task.id.clone(),
        trigger: trigger.to_owned(),
        chat_id: Some(chat_id.clone()),
        scheduled_for,
    }) {
        Ok(run) => run,
        Err(error) => {
            if !reused {
                let _ = deps.workspace.delete_chat(&chat_id);
            }
            return Err(EngineError::Other(error.to_string()));
        }
    };
    if !reused {
        let _ = deps
            .workspace
            .rename_chat(&chat_id, &format!("定时任务 · {}", task.name));
        if task.thread_mode != ScheduledThreadMode::NewThread {
            let _ = store.set_scheduled_task_chat(&task.id, Some(&chat_id));
        }
    }
    let instruction = prompt_override.unwrap_or(task.prompt.as_str());
    let prompt = run_prompt(task, instruction, &cwd, has_project);
    if let Err(error) = deps.doc_host.queue_scheduled_task(&chat_id, &prompt) {
        let reason = format!("无法启动执行会话：{error}");
        let _ = store.finish_scheduled_run(
            &run.id,
            ScheduledRunStatus::Failed,
            None,
            Some(&reason),
        );
        deps.bot.notify();
        return Err(EngineError::Other(reason));
    }
    deps.bot.notify();
    let (replay, rx) = subscription;
    spawn_watcher(deps.clone(), run.id.clone(), chat_id, replay, rx);
    store
        .scheduled_run(&run.id)
        .map_err(|error| EngineError::Other(error.to_string()))?
        .ok_or_else(|| EngineError::Other(format!("scheduled run {} vanished", run.id)))
}

/// Cut a fresh worktree for one run. An empty `base_ref` means the
/// repository's default branch; `start_from_origin` prefers the remote ref
/// and falls back to the local branch when the remote has none.
async fn create_run_worktree(
    deps: &BotDeps,
    repo_path: &str,
    task_name: &str,
    base_ref: &str,
    start_from_origin: bool,
) -> Result<String, EngineError> {
    let repo = Path::new(repo_path);
    let base = base_ref.trim();
    let base = if base.is_empty() {
        deps.repos
            .default_branch(repo)
            .await
            .unwrap_or_else(|| "HEAD".to_owned())
    } else {
        base.to_owned()
    };
    let hint = BranchName { namespace: "scheduled".into(), slug: worktree_slug(task_name) };
    if start_from_origin && base != "HEAD" {
        let remote = format!("origin/{base}");
        match deps.repos.create_worktree_named(repo, &remote, &hint).await {
            Ok(worktree) => return Ok(worktree.path),
            Err(error) => {
                tracing::debug!(target: "nia::scheduled", %error, "origin ref unavailable, using local branch");
            }
        }
    }
    deps.repos
        .create_worktree_named(repo, &base, &hint)
        .await
        .map(|worktree| worktree.path)
}

fn worktree_slug(name: &str) -> String {
    let mut slug = String::new();
    let mut last_dash = true;
    for ch in name.chars() {
        let lowered = ch.to_ascii_lowercase();
        if lowered.is_ascii_alphanumeric() {
            slug.push(lowered);
            last_dash = false;
        } else if !last_dash && slug.len() < 36 {
            slug.push('-');
            last_dash = true;
        }
    }
    let slug = slug.trim_matches('-').to_owned();
    if slug.is_empty() {
        "scheduled-task".to_owned()
    } else {
        slug
    }
}

fn run_prompt(task: &ScheduledTask, instruction: &str, cwd: &str, has_project: bool) -> String {
    let mut out = String::new();
    out.push_str("[定时任务] 这是定时任务按计划触发的一次自动执行，不是用户当场发的消息。\n");
    out.push_str(&format!("任务：{}\n", task.name));
    if has_project {
        out.push_str("工作目录：当前会话所在的项目目录，请在这个项目里完成下面的任务。\n");
    } else {
        out.push_str(&format!("工作目录：{cwd}（未绑定项目，在任务自己的目录里工作）\n"));
    }
    out.push_str(&format!(
        "触发时间：{}\n",
        nia_proto::local_time::local_now_display()
    ));
    out.push_str("请直接执行下面的任务内容。这是无人值守运行，没有用户在场：不要向用户提问，按最佳判断完成；完成后用简洁的中文给出本次执行的结果摘要。\n");
    out.push_str("权限边界：到点触发本身不是用户的新授权，你只能做任务说明允许的工作；不得代替用户执行需要本人批准或确认的动作——合并 PR、审批/批准、取消或关闭工单、发布或打标签、改权限或账户设置等。遇到这类情况或任何需要用户拍板的事，停下来在结果里写「需要人：要决定什么、为什么」，不要自己拍板，也不要调用需要用户原话授权的工具。\n\n");
    out.push_str("<task_instruction>\n");
    out.push_str(instruction.trim());
    out.push_str("\n</task_instruction>\n");
    out
}

fn truncate_chars(text: &str, limit: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= limit {
        trimmed.to_string()
    } else {
        let mut out: String = trimmed.chars().take(limit.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

/// What a run's event asks the watch loop to do.
enum Watched {
    Continue,
    Interrupted,
    Held(Option<String>),
    Finished,
}

/// Follow one run's chat until its turn ends.
pub fn spawn_watcher(
    deps: BotDeps,
    run_id: String,
    chat_id: String,
    replay: Vec<JournaledEvent>,
    mut rx: broadcast::Receiver<JournaledEvent>,
) {
    tokio::spawn(async move {
        let mut state = WatchState::default();
        let mut finished = false;
        for event in &replay {
            if event.seq <= state.last_seq {
                continue;
            }
            state.last_seq = event.seq;
            match state.observe(&deps, &run_id, &chat_id, event) {
                Watched::Finished => {
                    finished = true;
                    break;
                }
                Watched::Interrupted => {
                    state.held_done = None;
                    state.interrupted_at = Some(tokio::time::Instant::now());
                }
                Watched::Held(result) => {
                    state.interrupted_at = None;
                    state.held_done = Some((result, tokio::time::Instant::now()));
                }
                Watched::Continue => {
                    state.interrupted_at = None;
                }
            }
        }
        if finished {
            return;
        }
        let mut ticker = tokio::time::interval(TICKER);
        ticker.tick().await;
        loop {
            tokio::select! {
                event = rx.recv() => {
                    let event = match event {
                        Ok(event) => event,
                        Err(broadcast::error::RecvError::Lagged(_)) => {
                            let (gap, new_rx) = match deps.sessions.subscribe(&chat_id, state.last_seq) {
                                Ok(subscription) => subscription,
                                Err(error) => {
                                    fail_run(&deps, &run_id, &format!("定时任务运行的事件流丢失，无法恢复：{error}"));
                                    break;
                                }
                            };
                            rx = new_rx;
                            let mut done = false;
                            for missed in gap {
                                if missed.seq <= state.last_seq {
                                    continue;
                                }
                                state.last_seq = missed.seq;
                                match state.observe(&deps, &run_id, &chat_id, &missed) {
                                    Watched::Finished => {
                                        done = true;
                                        break;
                                    }
                                    Watched::Interrupted => {
                                        state.held_done = None;
                                        state.interrupted_at = Some(tokio::time::Instant::now());
                                    }
                                    Watched::Held(result) => {
                                        state.interrupted_at = None;
                                        state.held_done = Some((result, tokio::time::Instant::now()));
                                    }
                                    Watched::Continue => state.interrupted_at = None,
                                }
                            }
                            if done {
                                break;
                            }
                            continue;
                        }
                        Err(broadcast::error::RecvError::Closed) => {
                            fail_run(&deps, &run_id, "定时任务的执行会话结束了，但没有结果");
                            break;
                        }
                    };
                    if event.seq <= state.last_seq {
                        continue;
                    }
                    state.last_seq = event.seq;
                    match state.observe(&deps, &run_id, &chat_id, &event) {
                        Watched::Finished => break,
                        Watched::Interrupted => {
                            state.held_done = None;
                            state.interrupted_at = Some(tokio::time::Instant::now());
                        }
                        Watched::Held(result) => {
                            state.interrupted_at = None;
                            state.held_done = Some((result, tokio::time::Instant::now()));
                        }
                        Watched::Continue => {
                            state.interrupted_at = None;
                        }
                    }
                }
                _ = ticker.tick() => {
                    let still_running = deps
                        .bot
                        .store()
                        .scheduled_run(&run_id)
                        .ok()
                        .flatten()
                        .is_some_and(|run| run.status.is_running());
                    if !still_running {
                        break;
                    }
                    if let Some((result, since)) = state.held_done.clone()
                        && since.elapsed() >= HELD_FALLBACK_GRACE
                        && !deps.sessions.holds_background_work(&chat_id)
                        && !deps.sessions.waiting_on_background(&chat_id)
                        && !deps.sessions.turn_in_flight(&chat_id)
                    {
                        complete_run(&deps, &run_id, result.as_deref(), &state.all_text);
                        break;
                    }
                    if state.interrupted_at.is_some_and(|at| at.elapsed() >= INTERRUPT_GRACE) {
                        fail_run(&deps, &run_id, "定时任务被中断后没有回来");
                        break;
                    }
                }
            }
        }
    });
}

#[derive(Default)]
struct WatchState {
    last_seq: u64,
    all_text: String,
    interrupted_at: Option<tokio::time::Instant>,
    held_done: Option<(Option<String>, tokio::time::Instant)>,
}

impl WatchState {
    fn observe(
        &mut self,
        deps: &BotDeps,
        run_id: &str,
        chat_id: &str,
        event: &JournaledEvent,
    ) -> Watched {
        if let AgentEvent::TextDelta { text } = &event.event {
            self.all_text.push_str(text);
        }
        let fresh_turn = self
            .held_done
            .as_ref()
            .is_some_and(|(_, since)| since.elapsed() < HELD_FALLBACK_GRACE);
        if starts_new_turn(&event.event) && fresh_turn {
            self.held_done = None;
        }
        match &event.event {
            AgentEvent::Done {
                status,
                result,
                error,
                ..
            } => match status {
                DoneStatus::Completed => {
                    if deps.sessions.holds_background_work(chat_id)
                        || deps.sessions.waiting_on_background(chat_id)
                    {
                        return Watched::Held(result.clone());
                    }
                    complete_run(deps, run_id, result.as_deref(), &self.all_text);
                    Watched::Finished
                }
                DoneStatus::Errored => {
                    let reason = error
                        .clone()
                        .unwrap_or_else(|| "定时任务报错结束".to_owned());
                    fail_run(deps, run_id, &reason);
                    Watched::Finished
                }
                DoneStatus::Interrupted => Watched::Interrupted,
            },
            _ => Watched::Continue,
        }
    }
}

fn starts_new_turn(event: &AgentEvent) -> bool {
    match event {
        AgentEvent::TextDelta { text } => !text.trim().is_empty(),
        AgentEvent::ToolCall { .. } | AgentEvent::Steered { .. } => true,
        _ => false,
    }
}

fn complete_run(deps: &BotDeps, run_id: &str, result: Option<&str>, all_text: &str) {
    let store = deps.bot.store();
    let text = result
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| all_text.trim().to_owned());
    let summary = (!text.is_empty()).then(|| truncate_chars(&text, MAX_SUMMARY_CHARS));
    if let Ok(Some(_)) =
        store.finish_scheduled_run(run_id, ScheduledRunStatus::Ok, summary.as_deref(), None)
    {
        deps.bot.notify();
        notify_result_tip(deps, run_id);
    }
}

fn fail_run(deps: &BotDeps, run_id: &str, reason: &str) {
    let reason = truncate_chars(reason, 500);
    if let Ok(Some(_)) =
        deps.bot
            .store()
            .finish_scheduled_run(run_id, ScheduledRunStatus::Failed, None, Some(&reason))
    {
        deps.bot.notify();
        notify_result_tip(deps, run_id);
    }
}

/// One short line of the run's conclusion for the main-chat tip.
fn tip_brief(text: &str, limit: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    truncate_chars(&flat, limit)
}

/// What the main chat is shown when a Bot-owned scheduled run ends. It is a
/// quiet notice appended to the chat document, never a user message and
/// never a model turn; the full result stays on the run row.
pub fn compose_result_tip(task: &ScheduledTask, run: &ScheduledTaskRun) -> String {
    let at = nia_proto::local_time::local_display(run.finished_at.unwrap_or_else(Utc::now));
    let (label, body) = match run.status {
        ScheduledRunStatus::Ok => (
            "已完成",
            run.summary
                .as_deref()
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(|text| tip_brief(text, 180))
                .unwrap_or_else(|| "没有留下结果摘要，去定时任务页查看运行记录".into()),
        ),
        ScheduledRunStatus::Failed => (
            "失败",
            run.error
                .as_deref()
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(|text| tip_brief(text, 180))
                .unwrap_or_else(|| "没有记录失败原因".into()),
        ),
        ScheduledRunStatus::Cancelled => ("已取消", "本次运行被取消了".into()),
        ScheduledRunStatus::Running => ("正在运行", String::new()),
    };
    format!(
        "[定时任务回报] {}\n触发时间：{at}\n{label}：{body}",
        task.name.trim()
    )
}

/// Append a finished run's result to the Bot main chat as a quiet tip. Only
/// Bot-owned tasks have a main chat to tell; form-made tasks just keep their
/// run history. Idempotent per run (the notice id is the run id).
pub fn notify_result_tip(deps: &BotDeps, run_id: &str) {
    let run_id = run_id.to_owned();
    let run_id = run_id.as_str();
    let store = deps.bot.store();
    let Ok(Some(run)) = store.scheduled_run(run_id) else {
        return;
    };
    if run.status.is_running() || run.status == ScheduledRunStatus::Cancelled {
        return;
    }
    let Ok(Some(task)) = store.scheduled_task(&run.task_id) else {
        return;
    };
    let Some(bot_id) = task.bot_id.clone() else {
        return;
    };
    let Ok(Some(bot)) = store.bot(&bot_id) else {
        return;
    };
    let Some(home) = bot.home_chat_id.clone().filter(|id| !id.is_empty()) else {
        return;
    };
    let text = compose_result_tip(&task, &run);
    let message_id = format!("bot-scheduled-result-{run_id}");
    let run_id = run_id.to_owned();
    let deps = deps.clone();
    tokio::spawn(async move {
        if let Err(error) = deps
            .doc_host
            .append_bot_delivery_notice(&home, &message_id, &text)
            .await
        {
            tracing::warn!(target: "nia::scheduled", run = %run_id, %error, "scheduled result tip not delivered");
        }
    });
}

/// Reattach watchers to runs that were still going when the engine stopped.
pub fn restore_watchers(deps: &BotDeps) {
    let Ok(runs) = deps.bot.store().running_scheduled_runs() else {
        return;
    };
    for run in runs {
        let Some(chat_id) = run.chat_id.clone().filter(|id| !id.is_empty()) else {
            fail_run(deps, &run.id, "定时任务运行没有会话");
            continue;
        };
        match deps.sessions.subscribe(&chat_id, 0) {
            Ok((replay, rx)) => {
                spawn_watcher(deps.clone(), run.id.clone(), chat_id, replay, rx);
            }
            Err(error) => {
                tracing::warn!(target: "nia::scheduled", run = %run.id, %error, "restore scheduled run watcher failed");
                fail_run(
                    deps,
                    &run.id,
                    &format!("引擎重启后找不到定时任务的执行会话：{error}"),
                );
            }
        }
    }
}

// ---- RPC helpers ---------------------------------------------------------

/// Create a task from the person's form.
pub fn create_task(
    deps: &BotDeps,
    new: &NewScheduledTask,
) -> Result<ScheduledTask, EngineError> {
    let mut task = deps
        .bot
        .store()
        .create_scheduled_task(new)
        .map_err(|error| EngineError::Other(error.to_string()))?;
    super::scheduled_webhook::decorate_task(&mut task);
    deps.bot.notify();
    Ok(task)
}

/// Edit a task's fields and schedule.
pub fn update_task(
    deps: &BotDeps,
    id: &str,
    patch: &ScheduledTaskPatch,
) -> Result<ScheduledTask, EngineError> {
    let mut task = deps
        .bot
        .store()
        .update_scheduled_task(id, patch)
        .map_err(|error| EngineError::Other(error.to_string()))?;
    super::scheduled_webhook::decorate_task(&mut task);
    deps.bot.notify();
    Ok(task)
}

pub fn delete_task(deps: &BotDeps, id: &str) -> Result<bool, EngineError> {
    let removed = deps
        .bot
        .store()
        .delete_scheduled_task(id)
        .map_err(|error| EngineError::Other(error.to_string()))?;
    deps.bot.notify();
    Ok(removed)
}

pub fn set_enabled(
    deps: &BotDeps,
    id: &str,
    enabled: bool,
) -> Result<ScheduledTask, EngineError> {
    let mut task = deps
        .bot
        .store()
        .set_scheduled_task_enabled(id, enabled)
        .map_err(|error| EngineError::Other(error.to_string()))?;
    super::scheduled_webhook::decorate_task(&mut task);
    deps.bot.notify();
    Ok(task)
}

pub fn runs(
    deps: &BotDeps,
    task_id: Option<&str>,
    limit: u32,
) -> Result<Vec<ScheduledTaskRun>, EngineError> {
    deps.bot
        .store()
        .scheduled_runs(task_id, if limit == 0 { 100 } else { limit })
        .map_err(|error| EngineError::Other(error.to_string()))
}
