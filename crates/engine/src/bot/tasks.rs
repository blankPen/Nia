//! A Bot's background tasks: subagent-like long work that is not a ticket.
//!
//! A ticket carries a project binding, a worktree, a lease and a completion
//! policy. A background task is deliberately lighter: the Bot starts one
//! ordinary chat in a background folder (the Bot's own folder or a project
//! folder), hands it a self-contained instruction and returns at once. A
//! watcher follows that chat; when its turn ends the task records the
//! conclusion. The notice appears in the main chat without running its Bot.
//! Nothing here creates a ticket or touches the ticket scheduler.

use std::collections::HashMap;
use std::time::Duration;

use nia_bot::NewBotTask;
use nia_proto::agent::DoneStatus;
use nia_proto::bot::{BotTask, BotTaskStatus};
use nia_proto::AgentEvent;
use tokio::sync::broadcast;

use crate::EngineError;
use crate::JournaledEvent;
use crate::bot::BotDeps;

const INTERRUPT_GRACE: Duration = Duration::from_secs(120);
const HELD_FALLBACK_GRACE: Duration = Duration::from_secs(15);
const TICKER: Duration = Duration::from_secs(10);

/// What a background task's event asks the watch loop to do.
enum Watched {
    Continue,
    Interrupted,
    Held(Option<String>),
    Finished,
}

/// Start a background task for a Bot. Returns as soon as the task chat and
/// its ledger row exist; the work continues in the background.
pub async fn start_task(
    deps: &BotDeps,
    bot_id: &str,
    title: &str,
    prompt: &str,
    request: &str,
    project: Option<&str>,
) -> Result<BotTask, EngineError> {
    let store = deps.bot.store();
    let bot = store
        .bot(bot_id)
        .map_err(|error| EngineError::Other(error.to_string()))?
        .ok_or_else(|| EngineError::Other(format!("no such bot: {bot_id}")))?;
    let title = title.trim();
    if title.is_empty() {
        return Err(EngineError::Other("a background task needs a title".into()));
    }
    if prompt.trim().is_empty() {
        return Err(EngineError::Other(
            "a background task needs instructions for the background agent".into(),
        ));
    }
    let prompt = prompt.trim().to_owned();
    let request = request.trim().to_owned();

    // Resolve an optional project folder. No project: the task works in the
    // Bot's own folder, like a subagent with a scratch workspace.
    let device = deps.doc_host.device_id();
    let spaces = deps.workspace.read_spaces().unwrap_or_default();
    let excluded: std::collections::HashSet<String> = deps
        .bot
        .store()
        .project_exclusions(&bot.id)
        .unwrap_or_default()
        .into_iter()
        .collect();
    let pool = crate::bot::frontdesk::project_pool(&bot, &spaces, &device, &excluded);
    let chosen = match project.map(str::trim).filter(|value| !value.is_empty()) {
        Some(named) => Some(
            pool.iter()
                .find(|binding| binding.alias == named || binding.space_id == named)
                .cloned()
                .ok_or_else(|| {
                    EngineError::Other(format!(
                        "unknown project for this Bot: {named} (use bot_project_list)"
                    ))
                })?,
        ),
        None => None,
    };
    let (space_id, alias, cwd) = match &chosen {
        Some(binding) => {
            let space = spaces
                .iter()
                .find(|space| space.id == binding.space_id)
                .ok_or_else(|| {
                    EngineError::Other(format!("no such space: {}", binding.space_id))
                })?;
            (
                Some(binding.space_id.clone()),
                Some(binding.alias.clone()),
                space.path.clone(),
            )
        }
        None => {
            let folder = deps.bot.folder(&bot.folder);
            std::fs::create_dir_all(&folder)?;
            (None, None, folder.to_string_lossy().into_owned())
        }
    };

    let chat_id = uuid::Uuid::new_v4().to_string();
    let config = bot.worker_config();
    deps.workspace.create_chat_hosted(
        &chat_id,
        space_id.as_deref(),
        if space_id.is_none() {
            Some(device)
        } else {
            None
        },
        None,
        Some(config),
        Some(cwd.clone()),
        None,
        None,
    )?;
    // Subscribe before anything is queued, so a fast first turn cannot land
    // before the watcher is listening.
    let subscription = match deps.sessions.subscribe(&chat_id, 0) {
        Ok(subscription) => subscription,
        Err(error) => {
            let _ = deps.workspace.delete_chat(&chat_id);
            return Err(error);
        }
    };
    let task = match store.create_task(&NewBotTask {
        bot_id: bot.id.clone(),
        title: title.to_owned(),
        prompt: prompt.clone(),
        request,
        project: alias.clone(),
        space_id,
        cwd: cwd.clone(),
        chat_id: chat_id.clone(),
    }) {
        Ok(task) => task,
        Err(error) => {
            let _ = deps.workspace.delete_chat(&chat_id);
            return Err(EngineError::Other(error.to_string()));
        }
    };
    let trace = format!("task-{}", task.id);
    crate::activity::info("bot", "task.created", "后台任务已建立")
        .trace(&trace)
        .bot(bot_id)
        .chat(&chat_id)
        .ok(true)
        .data(serde_json::json!({"taskId": task.id, "title": task.title}))
        .emit();
    let _ = deps
        .workspace
        .rename_chat(&chat_id, &format!("{} · {}", task.id, task.title));
    let packet = crate::bot::prompt::task_packet(&bot, &task, &cwd, alias.as_deref());
    if let Err(error) = deps
        .doc_host
        .queue_message_with_behavior(&chat_id, &packet, Vec::new(), false)
    {
        let reason = error.to_string();
        crate::activity::error("bot", "task.queue_failed", "后台任务入队失败")
            .trace(&trace)
            .bot(bot_id)
            .chat(&chat_id)
            .ok(false)
            .error(&reason)
            .emit();
        let _ = store.finish_task(
            &task.id,
            BotTaskStatus::Failed,
            None,
            Some(reason.as_str()),
        );
        deps.bot.notify();
        return Err(error);
    }
    deps.bot.notify();
    let (replay, rx) = subscription;
    spawn_watcher(deps.clone(), task.id.clone(), chat_id, replay, rx);
    store
        .task(&task.id)
        .map_err(|error| EngineError::Other(error.to_string()))?
        .ok_or_else(|| EngineError::Other(format!("background task {} vanished", task.id)))
}

/// Cancel a running background task: stop its agent chat and mark it done.
pub async fn cancel_task(deps: &BotDeps, task_id: &str) -> Result<BotTask, EngineError> {
    let store = deps.bot.store();
    let task = store
        .task(task_id)
        .map_err(|error| EngineError::Other(error.to_string()))?
        .ok_or_else(|| EngineError::Other(format!("no such background task: {task_id}")))?;
    let cancelled = store
        .cancel_task(task_id)
        .map_err(|error| EngineError::Other(error.to_string()))?;
    if task.status.is_running() && cancelled.status == BotTaskStatus::Cancelled
        && let Some(chat_id) = cancelled.chat_id.as_deref()
    {
        let _ = deps.sessions.interrupt(chat_id).await;
        log_task_outcome(&cancelled, "info", "task.cancelled", "后台任务已取消");
    }
    deps.bot.notify();
    Ok(cancelled)
}

/// Follow one background task chat until its current turn ends.
pub fn spawn_watcher(
    deps: BotDeps,
    task_id: String,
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
            match state.observe(&deps, &task_id, &chat_id, event) {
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
                                    fail(&deps, &task_id, &format!("后台任务事件流丢失，无法恢复：{error}"));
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
                                match state.observe(&deps, &task_id, &chat_id, &missed) {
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
                            fail(&deps, &task_id, "后台任务会话结束了，但没有结果");
                            break;
                        }
                    };
                    if event.seq <= state.last_seq {
                        continue;
                    }
                    state.last_seq = event.seq;
                    match state.observe(&deps, &task_id, &chat_id, &event) {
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
                        .task(&task_id)
                        .ok()
                        .flatten()
                        .is_some_and(|task| task.status.is_running());
                    if !still_running {
                        break;
                    }
                    if let Some((result, since)) = state.held_done.clone()
                        && since.elapsed() >= HELD_FALLBACK_GRACE
                        && !deps.sessions.holds_background_work(&chat_id)
                        && !deps.sessions.waiting_on_background(&chat_id)
                        && !deps.sessions.turn_in_flight(&chat_id)
                    {
                        complete(&deps, &task_id, result.as_deref(), &state.all_text);
                        break;
                    }
                    if state.interrupted_at.is_some_and(|at| at.elapsed() >= INTERRUPT_GRACE) {
                        fail(&deps, &task_id, "后台任务被中断后没有回来");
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
        task_id: &str,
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
                    complete(deps, task_id, result.as_deref(), &self.all_text);
                    Watched::Finished
                }
                DoneStatus::Errored => {
                    let reason = error
                        .clone()
                        .unwrap_or_else(|| "后台任务报错结束".to_owned());
                    fail(deps, task_id, &reason);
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

fn complete(deps: &BotDeps, task_id: &str, result: Option<&str>, all_text: &str) {
    let store = deps.bot.store();
    let text = result
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| all_text.trim().to_owned());
    let result = (!text.is_empty()).then_some(text);
    let Ok(task) = store.finish_task(task_id, BotTaskStatus::Done, result.as_deref(), None) else {
        return;
    };
    deps.bot.notify();
    if task.status == BotTaskStatus::Done {
        log_task_outcome(&task, "info", "task.completed", "后台任务已完成");
        crate::bot::reporter::report_task(deps, &task);
    }
}

fn fail(deps: &BotDeps, task_id: &str, reason: &str) {
    let store = deps.bot.store();
    let Ok(task) = store.finish_task(task_id, BotTaskStatus::Failed, None, Some(reason)) else {
        return;
    };
    deps.bot.notify();
    if task.status == BotTaskStatus::Failed {
        log_task_outcome(&task, "error", "task.failed", "后台任务失败");
        crate::bot::reporter::report_task(deps, &task);
    }
}

fn log_task_outcome(task: &BotTask, level: &str, action: &str, summary: &str) {
    let mut event = crate::activity::event(level, "bot", action, summary)
        .trace(format!("task-{}", task.id))
        .bot(&task.bot_id)
        .ok(task.status == BotTaskStatus::Done)
        .data(serde_json::json!({"taskId": task.id, "status": task.status}));
    if let Some(chat) = &task.chat_id {
        event = event.chat(chat);
    }
    if let Some(error) = &task.error {
        event = event.error(error);
    }
    event.emit();
}

/// Reattach watchers to background tasks that were still running when the
/// engine last stopped.
pub fn restore_watchers(deps: &BotDeps) {
    let Ok(tasks) = deps.bot.store().tasks(None) else {
        return;
    };
    for task in tasks.into_iter().filter(|task| task.status.is_running()) {
        let Some(chat_id) = task.chat_id.clone().filter(|id| !id.is_empty()) else {
            fail(deps, &task.id, "后台任务没有会话");
            continue;
        };
        match deps.sessions.subscribe(&chat_id, 0) {
            Ok((replay, rx)) => {
                spawn_watcher(deps.clone(), task.id.clone(), chat_id, replay, rx);
            }
            Err(error) => {
                tracing::warn!(target: "nia::bot", task = %task.id, %error, "restore background task watcher failed");
                fail(deps, &task.id, &format!("引擎重启后找不到后台任务会话：{error}"));
            }
        }
    }
}

/// A tiny helper for tests and diagnostics: the task summaries keyed by id.
#[allow(dead_code)]
pub fn tasks_by_id(store: &nia_bot::BotStore) -> HashMap<String, BotTask> {
    store
        .tasks(None)
        .unwrap_or_default()
        .into_iter()
        .map(|task| (task.id.clone(), task))
        .collect()
}
