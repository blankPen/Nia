//! Bot-facing scheduled tasks: what the main chat's `bot_schedule_*` tools
//! call after authorization has been checked.
//!
//! A Bot only sees and manages the tasks it created (`scheduled_tasks.bot_id`);
//! tasks the person made in the form stay out of its reach. Each run still
//! happens in its own chat, never in the main chat, and its result is
//! appended to the main chat as a quiet `[定时任务回报]` notice — no model
//! turn is started for it.

use chrono::{DateTime, Utc};
use nia_bot::{NewScheduledTask, ScheduledTaskPatch};
use nia_proto::bot::{
    ScheduleSpec, ScheduledTask, ScheduledTaskRun, ScheduledThreadMode, ScheduledWorkspace,
};
use serde_json::{Value, json};

use crate::EngineError;
use crate::bot::BotDeps;

fn text<'a>(args: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|key| {
        args.get(*key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
    })
}

/// Read a schedule from tool arguments. Accepts either a tagged `schedule`
/// object or the flat forms the tools describe: `everyMinutes`, or `time`
/// (`HH:MM`, local) with optional `days`, or `runAt` (RFC 3339).
pub fn schedule_from_args(args: &Value) -> Result<ScheduleSpec, String> {
    if let Some(schedule) = args.get("schedule").filter(|value| value.is_object()) {
        return serde_json::from_value::<ScheduleSpec>(schedule.clone())
            .map_err(|error| format!("schedule 格式无效：{error}"));
    }
    if let Some(every) = args.get("everyMinutes").and_then(Value::as_u64) {
        if every > u64::from(u32::MAX) {
            return Err("everyMinutes 过大".into());
        }
        return Ok(ScheduleSpec::Interval { every_minutes: every as u32 });
    }
    if let Some(time) = text(args, &["time"]) {
        let mut days = Vec::new();
        if let Some(raw) = args.get("days").and_then(Value::as_array) {
            for day in raw {
                let Some(day) = day.as_u64().filter(|day| *day <= 6) else {
                    return Err("days 只能是 0（周一）到 6（周日）".into());
                };
                days.push(day as u8);
            }
        }
        return Ok(ScheduleSpec::Daily { time: time.to_owned(), days });
    }
    if let Some(run_at) = text(args, &["runAt"]) {
        let at = DateTime::parse_from_rfc3339(run_at)
            .map_err(|_| "runAt 需要 RFC3339 时间，例如 2027-01-02T09:00:00+08:00".to_string())?
            .with_timezone(&Utc);
        return Ok(ScheduleSpec::Once { run_at: at });
    }
    Err("缺少周期：用 everyMinutes（每 N 分钟，1 分钟到 7 天）或 time（本地 HH:MM，可带 days）或 runAt".into())
}

fn has_schedule_args(args: &Value) -> bool {
    ["schedule", "everyMinutes", "time", "days", "runAt"]
        .iter()
        .any(|key| args.get(*key).is_some_and(|value| !value.is_null()))
}

/// Resolve an optional project name (alias or spaceId) for this Bot.
fn resolve_project(
    deps: &BotDeps,
    bot_id: &str,
    wanted: &str,
) -> Result<(String, String, String), EngineError> {
    let store = deps.bot.store();
    let bot = store
        .bot(bot_id)
        .map_err(|error| EngineError::Other(error.to_string()))?
        .ok_or_else(|| EngineError::Other(format!("no such bot: {bot_id}")))?;
    let wanted = wanted.trim();
    let spaces = deps.workspace.read_spaces().unwrap_or_default();
    let excluded: std::collections::HashSet<String> = store
        .project_exclusions(bot_id)
        .unwrap_or_default()
        .into_iter()
        .collect();
    let pool = crate::bot::frontdesk::project_pool(
        &bot,
        &spaces,
        &deps.doc_host.device_id(),
        &excluded,
    );
    let binding = pool
        .iter()
        .find(|binding| binding.alias == wanted || binding.space_id == wanted)
        .ok_or_else(|| {
            EngineError::Other(format!(
                "unknown project for this Bot: {wanted} (use bot_project_list)"
            ))
        })?;
    let space = spaces
        .iter()
        .find(|space| space.id == binding.space_id)
        .ok_or_else(|| EngineError::Other(format!("no such space: {}", binding.space_id)))?;
    Ok((binding.space_id.clone(), binding.alias.clone(), space.path.clone()))
}

fn owned(deps: &BotDeps, bot_id: &str, task_id: &str) -> Result<ScheduledTask, EngineError> {
    let task = deps
        .bot
        .store()
        .scheduled_task(task_id)
        .map_err(|error| EngineError::Other(error.to_string()))?
        .ok_or_else(|| EngineError::Other(format!("no such scheduled task: {task_id}")))?;
    if task.bot_id.as_deref() != Some(bot_id) {
        return Err(EngineError::Other(format!(
            "no such scheduled task for this Bot: {task_id}（只能管理自己创建的定时任务）"
        )));
    }
    Ok(task)
}

/// The JSON view the Bot tools return: local times and a readable schedule.
pub fn task_view(task: &ScheduledTask) -> Value {
    let local = |at: DateTime<Utc>| nia_proto::local_time::local_rfc3339(at);
    json!({
        "id": task.id,
        "name": task.name,
        "prompt": task.prompt,
        "enabled": task.enabled,
        "schedule": task.schedule,
        "scheduleText": task.schedule.describe(),
        "nextRunAt": task.next_run_at.map(local),
        "lastRunAt": task.last_run_at.map(local),
        "lastRunStatus": task.last_run_status.map(|status| status.as_str()),
        "lastRunSummary": task.last_run_summary,
        "runCount": task.run_count,
        "project": task.project_name,
        "projectSpaceId": task.project_space_id,
        "createdAt": local(task.created_at),
        "updatedAt": local(task.updated_at),
    })
}

pub fn run_view(run: &ScheduledTaskRun) -> Value {
    let local = |at: DateTime<Utc>| nia_proto::local_time::local_rfc3339(at);
    json!({
        "id": run.id,
        "taskId": run.task_id,
        "trigger": run.trigger,
        "status": run.status.as_str(),
        "chatId": run.chat_id,
        "scheduledFor": run.scheduled_for.map(local),
        "summary": run.summary,
        "error": run.error,
        "startedAt": local(run.started_at),
        "finishedAt": run.finished_at.map(local),
    })
}

/// Create a task for this Bot from tool arguments.
pub fn create(deps: &BotDeps, bot_id: &str, args: &Value) -> Result<ScheduledTask, EngineError> {
    let name = text(args, &["name", "title"])
        .ok_or_else(|| EngineError::Other("name is required: one short line naming the task".into()))?;
    let prompt = text(args, &["prompt", "instructions"])
        .ok_or_else(|| EngineError::Other("prompt is required: what each run should do".into()))?;
    let schedule = schedule_from_args(args).map_err(EngineError::Other)?;
    let (project_space_id, project_name, project_path) = match text(args, &["project"]) {
        Some(wanted) => {
            let (space_id, name, path) = resolve_project(deps, bot_id, wanted)?;
            (Some(space_id), Some(name), Some(path))
        }
        None => (None, None, None),
    };
    let enabled = args.get("enabled").and_then(Value::as_bool).unwrap_or(true);
    let created = super::scheduled::create_task(
        deps,
        &NewScheduledTask {
            name: name.to_owned(),
            prompt: prompt.to_owned(),
            project_space_id,
            project_name,
            project_path,
            device_id: None,
            device_name: None,
            thread_mode: ScheduledThreadMode::NewThread,
            workspace: ScheduledWorkspace::Root,
            model: None,
            schedule,
            webhook_secret: None,
            enabled,
            bot_id: Some(bot_id.to_owned()),
        },
    )?;
    Ok(created)
}

/// The tasks this Bot created, oldest first.
pub fn list(deps: &BotDeps, bot_id: &str) -> Result<Vec<ScheduledTask>, EngineError> {
    let mut tasks = deps
        .bot
        .store()
        .scheduled_tasks_for_bot(bot_id)
        .map_err(|error| EngineError::Other(error.to_string()))?;
    for task in &mut tasks {
        super::scheduled_webhook::decorate_task(task);
    }
    Ok(tasks)
}

/// Edit name/prompt/schedule/project, or pause/resume, on a task this Bot owns.
pub fn update(
    deps: &BotDeps,
    bot_id: &str,
    task_id: &str,
    args: &Value,
) -> Result<ScheduledTask, EngineError> {
    let existing = owned(deps, bot_id, task_id)?;
    let name = text(args, &["name", "title"])
        .map(str::to_owned)
        .unwrap_or_else(|| existing.name.clone());
    let prompt = text(args, &["prompt", "instructions"])
        .map(str::to_owned)
        .unwrap_or_else(|| existing.prompt.clone());
    let schedule = if has_schedule_args(args) {
        schedule_from_args(args).map_err(EngineError::Other)?
    } else {
        existing.schedule.clone()
    };
    let (project_space_id, project_name, project_path) =
        if let Some(raw) = args.get("project").and_then(Value::as_str) {
            let raw = raw.trim();
            if raw.is_empty() {
                (None, None, None)
            } else {
                let (space_id, name, path) = resolve_project(deps, bot_id, raw)?;
                (Some(space_id), Some(name), Some(path))
            }
        } else {
            (
                existing.project_space_id.clone(),
                existing.project_name.clone(),
                existing.project_path.clone(),
            )
        };
    let mut task = super::scheduled::update_task(
        deps,
        task_id,
        &ScheduledTaskPatch {
            name,
            prompt,
            project_space_id,
            project_name,
            project_path,
            device_id: existing.device_id.clone(),
            device_name: existing.device_name.clone(),
            thread_mode: existing.thread_mode,
            workspace: existing.workspace.clone(),
            model: existing.model.clone(),
            schedule,
            webhook_secret: None,
        },
    )?;
    if let Some(enabled) = args.get("enabled").and_then(Value::as_bool)
        && enabled != task.enabled
    {
        task = super::scheduled::set_enabled(deps, task_id, enabled)?;
    }
    Ok(task)
}

/// Delete a task this Bot owns (and its run history).
pub fn delete(deps: &BotDeps, bot_id: &str, task_id: &str) -> Result<bool, EngineError> {
    owned(deps, bot_id, task_id)?;
    super::scheduled::delete_task(deps, task_id)
}

/// Run a task this Bot owns once, right now, without touching its schedule.
pub async fn run_now(
    deps: &BotDeps,
    bot_id: &str,
    task_id: &str,
) -> Result<ScheduledTaskRun, EngineError> {
    owned(deps, bot_id, task_id)?;
    super::scheduled::run_now(deps, task_id).await
}

/// The run history of a task this Bot owns, newest first.
pub fn runs(
    deps: &BotDeps,
    bot_id: &str,
    task_id: &str,
    limit: u32,
) -> Result<Vec<ScheduledTaskRun>, EngineError> {
    owned(deps, bot_id, task_id)?;
    super::scheduled::runs(deps, Some(task_id), limit)
}
