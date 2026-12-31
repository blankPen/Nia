//! Scheduled tasks: a person's own periodic agent runs.
//!
//! Two tables in the Bot ledger: `scheduled_tasks` (what to run, where, and
//! when next) and `scheduled_task_runs` (one row per execution, with the
//! chat it ran in, its status and its result). The engine's supervisor reads
//! due tasks and writes run rows; the UI reads both through RPC.

use chrono::{DateTime, TimeZone, Utc};
use nia_proto::bot::{
    ScheduleSpec, ScheduledModelSelection, ScheduledRunStatus, ScheduledTask, ScheduledTaskRun,
    ScheduledTaskWebhook, ScheduledThreadMode, ScheduledWorkspace,
};
use rusqlite::{Connection, OptionalExtension, params};

use super::{BotStore, Result, StoreError};

/// What a new task carries from the form.
#[derive(Debug, Clone)]
pub struct NewScheduledTask {
    pub name: String,
    pub prompt: String,
    pub project_space_id: Option<String>,
    pub project_name: Option<String>,
    pub project_path: Option<String>,
    pub device_id: Option<String>,
    pub device_name: Option<String>,
    pub thread_mode: ScheduledThreadMode,
    pub workspace: ScheduledWorkspace,
    pub model: Option<ScheduledModelSelection>,
    pub schedule: ScheduleSpec,
    /// Required when the schedule is a webhook with a signature check.
    pub webhook_secret: Option<String>,
    pub enabled: bool,
    /// Set when a Bot created the task from its main chat; `None` for tasks
    /// made from the person's form.
    pub bot_id: Option<String>,
}

/// What editing a task may change. An empty `webhook_secret` on a task that
/// already stores one keeps the stored secret.
#[derive(Debug, Clone)]
pub struct ScheduledTaskPatch {
    pub name: String,
    pub prompt: String,
    pub project_space_id: Option<String>,
    pub project_name: Option<String>,
    pub project_path: Option<String>,
    pub device_id: Option<String>,
    pub device_name: Option<String>,
    pub thread_mode: ScheduledThreadMode,
    pub workspace: ScheduledWorkspace,
    pub model: Option<ScheduledModelSelection>,
    pub schedule: ScheduleSpec,
    pub webhook_secret: Option<String>,
}

/// A run row to insert: the engine has made the chat and is about to queue
/// the instruction.
#[derive(Debug, Clone)]
pub struct NewScheduledRun {
    pub task_id: String,
    pub trigger: String,
    pub chat_id: Option<String>,
    pub scheduled_for: Option<DateTime<Utc>>,
}

/// Additive tables; safe to run on every open.
pub(super) fn prepare(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS scheduled_tasks (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            prompt TEXT NOT NULL DEFAULT '',
            project_space_id TEXT,
            project_name TEXT,
            project_path TEXT,
            schedule_json TEXT NOT NULL,
            enabled INTEGER NOT NULL DEFAULT 1,
            next_run_at INTEGER,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS scheduled_task_runs (
            id TEXT PRIMARY KEY,
            task_id TEXT NOT NULL REFERENCES scheduled_tasks(id) ON DELETE CASCADE,
            trigger TEXT NOT NULL DEFAULT 'schedule',
            status TEXT NOT NULL CHECK (status IN ('running','ok','failed','cancelled')),
            chat_id TEXT,
            scheduled_for INTEGER,
            summary TEXT,
            error TEXT,
            started_at INTEGER NOT NULL,
            finished_at INTEGER
        );
        CREATE INDEX IF NOT EXISTS idx_scheduled_runs_task
            ON scheduled_task_runs(task_id, started_at DESC);
        CREATE INDEX IF NOT EXISTS idx_scheduled_runs_status
            ON scheduled_task_runs(status);
        CREATE INDEX IF NOT EXISTS idx_scheduled_tasks_due
            ON scheduled_tasks(enabled, next_run_at);
        CREATE TABLE IF NOT EXISTS scheduled_webhook_replays (
            task_id TEXT NOT NULL,
            key TEXT NOT NULL,
            seen_at INTEGER NOT NULL,
            PRIMARY KEY (task_id, key)
        );",
    )?;
    // Columns added after the first release: add them in place on old ledgers.
    let mut existing = std::collections::HashSet::new();
    {
        let mut statement = conn.prepare("PRAGMA table_info(scheduled_tasks)")?;
        let rows = statement.query_map([], |row| row.get::<_, String>(1))?;
        for row in rows {
            existing.insert(row?);
        }
    }
    for (column, ddl) in [
        ("device_id", "TEXT"),
        ("device_name", "TEXT"),
        ("thread_mode", "TEXT NOT NULL DEFAULT 'new_thread'"),
        ("chat_id", "TEXT"),
        ("workspace_json", "TEXT"),
        ("model_json", "TEXT"),
        ("webhook_secret", "TEXT"),
        ("bot_id", "TEXT"),
    ] {
        if !existing.contains(column) {
            conn.execute(
                &format!("ALTER TABLE scheduled_tasks ADD COLUMN {column} {ddl}"),
                [],
            )?;
        }
    }
    Ok(())
}

/// Resolve the endpoint token and secret for a schedule being saved: a new
/// webhook schedule keeps the old token when one existed (so the URL the
/// person already configured in the sender never changes) and otherwise gets
/// a fresh random one. The secret is kept unless a new non-empty one is given.
fn settle_webhook(
    schedule: &mut ScheduleSpec,
    old_token: Option<String>,
    old_secret: Option<String>,
    new_secret: Option<String>,
) -> Result<Option<String>> {
    let ScheduleSpec::Webhook { endpoint_token, signature, .. } = schedule else {
        return Ok(None);
    };
    if endpoint_token.trim().is_empty() {
        *endpoint_token = old_token.unwrap_or_else(crate::ids::new_webhook_token);
    }
    if signature.is_none() {
        return Ok(None);
    }
    let old = old_secret.unwrap_or_default();
    let new = new_secret.unwrap_or_default();
    let secret = if !new.trim().is_empty() { new.trim().to_owned() } else { old };
    if secret.is_empty() {
        return Err(StoreError::Invalid("签名校验需要填写密钥".into()));
    }
    Ok(Some(secret))
}

fn webhook_endpoint_path(token: &str) -> String {
    format!("/api/hooks/scheduled-task/{token}")
}

fn timestamp(seconds: i64) -> DateTime<Utc> {
    Utc.timestamp_opt(seconds, 0)
        .single()
        .unwrap_or_else(Utc::now)
}

fn optional_timestamp(seconds: Option<i64>) -> Option<DateTime<Utc>> {
    seconds.map(timestamp)
}

fn normalize_new(new: &NewScheduledTask) -> Result<()> {
    let name = new.name.trim();
    if name.is_empty() {
        return Err(StoreError::Invalid("定时任务需要一个名称".into()));
    }
    if new.prompt.trim().is_empty() {
        return Err(StoreError::Invalid("定时任务需要填写执行内容".into()));
    }
    // The schedule is validated by the caller after `settle_webhook` has
    // filled in the token a new webhook gets, so an empty token is fine here.
    Ok(())
}

fn read_task(row: &rusqlite::Row<'_>) -> rusqlite::Result<ScheduledTask> {
    let schedule_json: String = row.get("schedule_json")?;
    let schedule: ScheduleSpec = serde_json::from_str(&schedule_json)
        .unwrap_or(ScheduleSpec::Interval { every_minutes: 60 });
    let last_run_status: Option<String> = row.get("last_run_status").ok().flatten();
    let run_count: i64 = row.get("run_count").ok().flatten().unwrap_or(0);
    let workspace_json: Option<String> = row.get("workspace_json").ok().flatten();
    let workspace: ScheduledWorkspace = workspace_json
        .as_deref()
        .and_then(|json| serde_json::from_str(json).ok())
        .unwrap_or_default();
    let model_json: Option<String> = row.get("model_json").ok().flatten();
    let model: Option<ScheduledModelSelection> =
        model_json.as_deref().and_then(|json| serde_json::from_str(json).ok());
    let thread_mode: String = row
        .get::<_, Option<String>>("thread_mode")
        .ok()
        .flatten()
        .unwrap_or_default();
    let has_secret: bool = row
        .get::<_, Option<String>>("webhook_secret")
        .ok()
        .flatten()
        .is_some_and(|secret| !secret.is_empty());
    let webhook = match &schedule {
        ScheduleSpec::Webhook { endpoint_token, .. } => Some(ScheduledTaskWebhook {
            path: webhook_endpoint_path(endpoint_token),
            // Filled in by the engine, which knows the listener's address.
            url: String::new(),
            has_secret,
        }),
        _ => None,
    };
    Ok(ScheduledTask {
        id: row.get("id")?,
        name: row.get("name")?,
        prompt: row.get("prompt")?,
        project_space_id: row.get("project_space_id")?,
        project_name: row.get("project_name")?,
        project_path: row.get("project_path")?,
        device_id: row.get("device_id").ok().flatten(),
        device_name: row.get("device_name").ok().flatten(),
        thread_mode: ScheduledThreadMode::from_str_lossy(&thread_mode),
        chat_id: row.get("chat_id").ok().flatten(),
        workspace,
        model,
        schedule,
        bot_id: row.get("bot_id").ok().flatten(),
        webhook,
        enabled: row.get::<_, i64>("enabled")? != 0,
        next_run_at: optional_timestamp(row.get("next_run_at")?),
        last_run_at: optional_timestamp(row.get("last_run_at").ok().flatten()),
        last_run_status: last_run_status
            .as_deref()
            .and_then(ScheduledRunStatus::from_str_lossy),
        last_run_summary: row.get("last_run_summary").ok().flatten(),
        run_count: run_count.max(0) as u32,
        created_at: timestamp(row.get("created_at")?),
        updated_at: timestamp(row.get("updated_at")?),
    })
}

/// The task columns plus the latest run's status and excerpt, so the list
/// needs one query.
const TASK_SELECT: &str = "
    SELECT t.*,
      (SELECT r.status FROM scheduled_task_runs r WHERE r.task_id = t.id
        ORDER BY r.started_at DESC, r.rowid DESC LIMIT 1) AS last_run_status,
      (SELECT substr(COALESCE(NULLIF(r.summary, ''), r.error, ''), 1, 240)
         FROM scheduled_task_runs r WHERE r.task_id = t.id
        ORDER BY r.started_at DESC, r.rowid DESC LIMIT 1) AS last_run_summary,
      (SELECT r.started_at FROM scheduled_task_runs r WHERE r.task_id = t.id
        ORDER BY r.started_at DESC, r.rowid DESC LIMIT 1) AS last_run_at,
      (SELECT COUNT(*) FROM scheduled_task_runs r WHERE r.task_id = t.id) AS run_count
    FROM scheduled_tasks t";

fn read_run(row: &rusqlite::Row<'_>) -> rusqlite::Result<ScheduledTaskRun> {
    let status: String = row.get("status")?;
    Ok(ScheduledTaskRun {
        id: row.get("id")?,
        task_id: row.get("task_id")?,
        trigger: row.get("trigger")?,
        status: ScheduledRunStatus::from_str_lossy(&status).unwrap_or(ScheduledRunStatus::Failed),
        chat_id: row.get("chat_id")?,
        scheduled_for: optional_timestamp(row.get("scheduled_for")?),
        summary: row.get("summary")?,
        error: row.get("error")?,
        started_at: timestamp(row.get("started_at")?),
        finished_at: optional_timestamp(row.get("finished_at")?),
    })
}

impl BotStore {
    /// Every scheduled task, oldest first, with its last-run excerpt.
    pub fn scheduled_tasks(&self) -> Result<Vec<ScheduledTask>> {
        self.with(|conn| {
            let mut statement = conn.prepare(&format!("{TASK_SELECT} ORDER BY t.created_at ASC, t.rowid ASC"))?;
            let rows = statement
                .query_map([], read_task)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        })
    }

    pub fn scheduled_task(&self, id: &str) -> Result<Option<ScheduledTask>> {
        self.with(|conn| {
            conn.query_row(
                &format!("{TASK_SELECT} WHERE t.id = ?1"),
                [id],
                read_task,
            )
            .optional()
            .map_err(StoreError::from)
        })
    }

    /// Tasks one Bot created from its main chat, oldest first.
    pub fn scheduled_tasks_for_bot(&self, bot_id: &str) -> Result<Vec<ScheduledTask>> {
        self.with(|conn| {
            let mut statement = conn.prepare(&format!(
                "{TASK_SELECT} WHERE t.bot_id = ?1 ORDER BY t.created_at ASC, t.rowid ASC"
            ))?;
            let rows = statement
                .query_map([bot_id], read_task)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        })
    }

    pub fn create_scheduled_task(&self, new: &NewScheduledTask) -> Result<ScheduledTask> {
        normalize_new(new)?;
        let id = crate::ids::new_scheduled_task_id();
        let now = Utc::now();
        let mut schedule = new.schedule.clone();
        let secret = settle_webhook(&mut schedule, None, None, new.webhook_secret.clone())?;
        schedule.validate().map_err(StoreError::Invalid)?;
        let schedule_json = serde_json::to_string(&schedule)
            .map_err(|error| StoreError::Invalid(error.to_string()))?;
        let workspace_json = serde_json::to_string(&new.workspace)
            .map_err(|error| StoreError::Invalid(error.to_string()))?;
        let model_json = new
            .model
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|error| StoreError::Invalid(error.to_string()))?;
        let next_run_at = new.enabled.then(|| schedule.next_after(now)).flatten();
        let name = new.name.trim().to_owned();
        let prompt = new.prompt.trim().to_owned();
        self.with(|conn| {
            conn.execute(
                "INSERT INTO scheduled_tasks (id, name, prompt, project_space_id, project_name,
                     project_path, device_id, device_name, thread_mode, workspace_json,
                     model_json, schedule_json, webhook_secret, bot_id, enabled, next_run_at,
                     created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15,
                     ?16, ?17, ?17)",
                params![
                    id,
                    name,
                    prompt,
                    new.project_space_id,
                    new.project_name,
                    new.project_path,
                    new.device_id,
                    new.device_name,
                    new.thread_mode.as_str(),
                    workspace_json,
                    model_json,
                    schedule_json,
                    secret,
                    new.bot_id.as_deref().map(str::trim).filter(|id| !id.is_empty()),
                    i64::from(new.enabled),
                    next_run_at.map(|at| at.timestamp()),
                    now.timestamp(),
                ],
            )?;
            conn.query_row(
                &format!("{TASK_SELECT} WHERE t.id = ?1"),
                [&id],
                read_task,
            )
            .map_err(StoreError::from)
        })
    }

    /// Replace the editable fields. A schedule or enabled change recomputes
    /// the next run from now; an edit that leaves the schedule alone keeps
    /// the pending slot (so fixing a typo never pushes the run back). A
    /// change of thread mode, workspace, device or project drops the reused
    /// chat so the next run starts cleanly in the new place.
    pub fn update_scheduled_task(
        &self,
        id: &str,
        patch: &ScheduledTaskPatch,
    ) -> Result<ScheduledTask> {
        let probe = NewScheduledTask {
            name: patch.name.clone(),
            prompt: patch.prompt.clone(),
            project_space_id: patch.project_space_id.clone(),
            project_name: patch.project_name.clone(),
            project_path: patch.project_path.clone(),
            device_id: patch.device_id.clone(),
            device_name: patch.device_name.clone(),
            thread_mode: patch.thread_mode,
            workspace: patch.workspace.clone(),
            model: patch.model.clone(),
            schedule: patch.schedule.clone(),
            webhook_secret: patch.webhook_secret.clone(),
            enabled: true,
            bot_id: None,
        };
        normalize_new(&probe)?;
        let now = Utc::now();
        let name = patch.name.trim().to_owned();
        let prompt = patch.prompt.trim().to_owned();
        self.with(|conn| {
            let transaction = conn.transaction()?;
            let existing = transaction
                .query_row("SELECT * FROM scheduled_tasks WHERE id = ?1", [id], |row| {
                    Ok((
                        row.get::<_, String>("schedule_json")?,
                        row.get::<_, i64>("enabled")? != 0,
                        row.get::<_, Option<i64>>("next_run_at")?,
                        row.get::<_, Option<String>>("chat_id")?,
                        row.get::<_, Option<String>>("thread_mode")?,
                        row.get::<_, Option<String>>("workspace_json")?,
                        row.get::<_, Option<String>>("device_id")?,
                        row.get::<_, Option<String>>("project_space_id")?,
                        row.get::<_, Option<String>>("project_path")?,
                        row.get::<_, Option<String>>("webhook_secret")?,
                    ))
                })
                .optional()?;
            let Some((
                old_schedule,
                enabled,
                old_next,
                old_chat,
                old_thread_mode,
                old_workspace,
                old_device,
                old_space,
                old_path,
                old_secret,
            )) = existing
            else {
                return Err(StoreError::NoSuchTicket(id.to_owned()));
            };
            let old_spec: Option<ScheduleSpec> = serde_json::from_str(&old_schedule).ok();
            let old_token = match &old_spec {
                Some(ScheduleSpec::Webhook { endpoint_token, .. }) => {
                    Some(endpoint_token.clone())
                }
                _ => None,
            };
            let mut schedule = patch.schedule.clone();
            let secret = settle_webhook(
                &mut schedule,
                old_token,
                old_secret.clone(),
                patch.webhook_secret.clone(),
            )?;
            schedule.validate().map_err(StoreError::Invalid)?;
            let schedule_json = serde_json::to_string(&schedule)
                .map_err(|error| StoreError::Invalid(error.to_string()))?;
            let workspace_json = serde_json::to_string(&patch.workspace)
                .map_err(|error| StoreError::Invalid(error.to_string()))?;
            let model_json = patch
                .model
                .as_ref()
                .map(serde_json::to_string)
                .transpose()
                .map_err(|error| StoreError::Invalid(error.to_string()))?;
            let old_workspace = old_workspace.unwrap_or_default();
            let old_thread_mode = old_thread_mode.unwrap_or_default();
            let chat_id = if old_thread_mode == patch.thread_mode.as_str()
                && old_workspace == workspace_json
                && old_device == patch.device_id
                && old_space == patch.project_space_id
                && old_path == patch.project_path
            {
                old_chat
            } else {
                None
            };
            let same_schedule = old_schedule == schedule_json;
            let next_run_at = if !enabled {
                None
            } else if same_schedule {
                old_next
                    .map(timestamp)
                    .or_else(|| schedule.next_after(now))
            } else {
                schedule.next_after(now)
            };
            transaction.execute(
                "UPDATE scheduled_tasks SET name = ?2, prompt = ?3, project_space_id = ?4,
                     project_name = ?5, project_path = ?6, device_id = ?7, device_name = ?8,
                     thread_mode = ?9, workspace_json = ?10, model_json = ?11, chat_id = ?12,
                     schedule_json = ?13, webhook_secret = ?14, next_run_at = ?15,
                     updated_at = ?16 WHERE id = ?1",
                params![
                    id,
                    name,
                    prompt,
                    patch.project_space_id,
                    patch.project_name,
                    patch.project_path,
                    patch.device_id,
                    patch.device_name,
                    patch.thread_mode.as_str(),
                    workspace_json,
                    model_json,
                    chat_id,
                    schedule_json,
                    secret,
                    next_run_at.map(|at| at.timestamp()),
                    now.timestamp(),
                ],
            )?;
            let task = transaction
                .query_row(&format!("{TASK_SELECT} WHERE t.id = ?1"), [id], read_task)
                .map_err(StoreError::from)?;
            transaction.commit()?;
            Ok(task)
        })
    }

    /// Delete a task and its history. Returns whether the task existed.
    pub fn delete_scheduled_task(&self, id: &str) -> Result<bool> {
        self.with(|conn| {
            let transaction = conn.transaction()?;
            transaction.execute("DELETE FROM scheduled_task_runs WHERE task_id = ?1", [id])?;
            transaction
                .execute("DELETE FROM scheduled_webhook_replays WHERE task_id = ?1", [id])?;
            let removed = transaction.execute("DELETE FROM scheduled_tasks WHERE id = ?1", [id])?;
            transaction.commit()?;
            Ok(removed > 0)
        })
    }

    /// Pause or resume a task. Resuming computes the next slot from now, so a
    /// task paused for a week doesn't fire the whole backlog at once.
    pub fn set_scheduled_task_enabled(&self, id: &str, enabled: bool) -> Result<ScheduledTask> {
        let now = Utc::now();
        self.with(|conn| {
            let transaction = conn.transaction()?;
            let schedule_json: Option<String> = transaction
                .query_row(
                    "SELECT schedule_json FROM scheduled_tasks WHERE id = ?1",
                    [id],
                    |row| row.get(0),
                )
                .optional()?;
            let Some(schedule_json) = schedule_json else {
                return Err(StoreError::NoSuchTicket(id.to_owned()));
            };
            let next_run_at = if enabled {
                serde_json::from_str::<ScheduleSpec>(&schedule_json)
                    .ok()
                    .and_then(|spec| spec.next_after(now))
            } else {
                None
            };
            transaction.execute(
                "UPDATE scheduled_tasks SET enabled = ?2, next_run_at = ?3, updated_at = ?4
                 WHERE id = ?1",
                params![
                    id,
                    i64::from(enabled),
                    next_run_at.map(|at| at.timestamp()),
                    now.timestamp()
                ],
            )?;
            let task = transaction
                .query_row(&format!("{TASK_SELECT} WHERE t.id = ?1"), [id], read_task)
                .map_err(StoreError::from)?;
            transaction.commit()?;
            Ok(task)
        })
    }

    /// Remember the reused thread (Continue / FreshSession modes) so the
    /// next run lands in the same chat.
    pub fn set_scheduled_task_chat(&self, id: &str, chat_id: Option<&str>) -> Result<()> {
        self.with(|conn| {
            conn.execute(
                "UPDATE scheduled_tasks SET chat_id = ?2 WHERE id = ?1",
                params![id, chat_id],
            )?;
            Ok(())
        })
    }

    /// The stored HMAC secret of a task's webhook signature check, if any.
    pub fn scheduled_task_webhook_secret(&self, id: &str) -> Result<Option<String>> {
        self.with(|conn| {
            let secret: Option<String> = conn
                .query_row(
                    "SELECT webhook_secret FROM scheduled_tasks WHERE id = ?1",
                    [id],
                    |row| row.get(0),
                )
                .optional()?
                .flatten();
            Ok(secret.filter(|secret| !secret.is_empty()))
        })
    }

    /// Find the task whose webhook endpoint token is `token`.
    pub fn scheduled_task_by_webhook_token(&self, token: &str) -> Result<Option<ScheduledTask>> {
        Ok(self.scheduled_tasks()?.into_iter().find(|task| {
            matches!(
                &task.schedule,
                ScheduleSpec::Webhook { endpoint_token, .. } if endpoint_token == token
            )
        }))
    }

    /// Claim a replay key for a task. Returns `true` when the key was already
    /// seen inside `window_seconds` (the delivery is a duplicate and must be
    /// skipped); otherwise records it and returns `false`.
    pub fn claim_webhook_replay(
        &self,
        task_id: &str,
        key: &str,
        window_seconds: i64,
    ) -> Result<bool> {
        let now = Utc::now().timestamp();
        let window = window_seconds.max(1);
        self.with(|conn| {
            let seen: Option<i64> = conn
                .query_row(
                    "SELECT seen_at FROM scheduled_webhook_replays WHERE task_id = ?1 AND key = ?2",
                    params![task_id, key],
                    |row| row.get(0),
                )
                .optional()?;
            if let Some(seen_at) = seen
                && now - seen_at < window
            {
                return Ok(true);
            }
            conn.execute(
                "INSERT INTO scheduled_webhook_replays (task_id, key, seen_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(task_id, key) DO UPDATE SET seen_at = excluded.seen_at",
                params![task_id, key, now],
            )?;
            conn.execute(
                "DELETE FROM scheduled_webhook_replays WHERE task_id = ?1 AND seen_at < ?2",
                params![task_id, now - window.max(7 * 24 * 60 * 60)],
            )?;
            Ok(false)
        })
    }

    /// Enabled tasks whose slot has come and that have no run in flight.
    pub fn due_scheduled_tasks(&self, now: DateTime<Utc>) -> Result<Vec<ScheduledTask>> {
        self.with(|conn| {
            let mut statement = conn.prepare(&format!(
                "{TASK_SELECT}
                 WHERE t.enabled = 1 AND t.next_run_at IS NOT NULL AND t.next_run_at <= ?1
                   AND NOT EXISTS (SELECT 1 FROM scheduled_task_runs r
                                   WHERE r.task_id = t.id AND r.status = 'running')
                 ORDER BY t.next_run_at ASC, t.created_at ASC"
            ))?;
            let rows = statement
                .query_map([now.timestamp()], read_task)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        })
    }

    /// Move a task's pending slot (after a scheduled run was started, or to
    /// skip one). A disabled task keeps no slot.
    pub fn advance_scheduled_task(
        &self,
        id: &str,
        next_run_at: Option<DateTime<Utc>>,
    ) -> Result<()> {
        self.with(|conn| {
            conn.execute(
                "UPDATE scheduled_tasks SET next_run_at = CASE WHEN enabled = 1 THEN ?2 ELSE NULL END,
                     updated_at = ?3 WHERE id = ?1",
                params![id, next_run_at.map(|at| at.timestamp()), Utc::now().timestamp()],
            )?;
            Ok(())
        })
    }

    /// Whether a task currently has a run in flight.
    pub fn scheduled_task_running(&self, task_id: &str) -> Result<bool> {
        self.with(|conn| {
            let count: i64 = conn.query_row(
                "SELECT COUNT(*) FROM scheduled_task_runs WHERE task_id = ?1 AND status = 'running'",
                [task_id],
                |row| row.get(0),
            )?;
            Ok(count > 0)
        })
    }

    /// Record the start of a run. The row is `running` until finished.
    pub fn start_scheduled_run(&self, new: &NewScheduledRun) -> Result<ScheduledTaskRun> {
        let id = crate::ids::new_scheduled_run_id();
        let now = Utc::now();
        self.with(|conn| {
            let exists: i64 = conn.query_row(
                "SELECT COUNT(*) FROM scheduled_tasks WHERE id = ?1",
                [&new.task_id],
                |row| row.get(0),
            )?;
            if exists == 0 {
                return Err(StoreError::NoSuchTicket(new.task_id.clone()));
            }
            conn.execute(
                "INSERT INTO scheduled_task_runs (id, task_id, trigger, status, chat_id,
                     scheduled_for, started_at)
                 VALUES (?1, ?2, ?3, 'running', ?4, ?5, ?6)",
                params![
                    id,
                    new.task_id,
                    new.trigger,
                    new.chat_id,
                    new.scheduled_for.map(|at| at.timestamp()),
                    now.timestamp(),
                ],
            )?;
            conn.query_row("SELECT * FROM scheduled_task_runs WHERE id = ?1", [&id], read_run)
                .map_err(StoreError::from)
        })
    }

    /// Finish a running run. A run already finished is returned unchanged.
    pub fn finish_scheduled_run(
        &self,
        run_id: &str,
        status: ScheduledRunStatus,
        summary: Option<&str>,
        error: Option<&str>,
    ) -> Result<Option<ScheduledTaskRun>> {
        if status.is_running() {
            return Err(StoreError::Invalid("a finished run needs a terminal status".into()));
        }
        let now = Utc::now();
        self.with(|conn| {
            conn.execute(
                "UPDATE scheduled_task_runs SET status = ?2, summary = COALESCE(?3, summary),
                     error = COALESCE(?4, error), finished_at = ?5
                 WHERE id = ?1 AND status = 'running'",
                params![run_id, status.as_str(), summary, error, now.timestamp()],
            )?;
            conn.query_row(
                "SELECT * FROM scheduled_task_runs WHERE id = ?1",
                [run_id],
                read_run,
            )
            .optional()
            .map_err(StoreError::from)
        })
    }

    pub fn scheduled_run(&self, run_id: &str) -> Result<Option<ScheduledTaskRun>> {
        self.with(|conn| {
            conn.query_row(
                "SELECT * FROM scheduled_task_runs WHERE id = ?1",
                [run_id],
                read_run,
            )
            .optional()
            .map_err(StoreError::from)
        })
    }

    /// Runs newest first; one task's, or every task's when `None`.
    pub fn scheduled_runs(
        &self,
        task_id: Option<&str>,
        limit: u32,
    ) -> Result<Vec<ScheduledTaskRun>> {
        let limit = limit.clamp(1, 500) as i64;
        self.with(|conn| match task_id {
            Some(task_id) => {
                let mut statement = conn.prepare(
                    "SELECT * FROM scheduled_task_runs WHERE task_id = ?1
                     ORDER BY started_at DESC, rowid DESC LIMIT ?2",
                )?;
                let rows = statement
                    .query_map(params![task_id, limit], read_run)?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(rows)
            }
            None => {
                let mut statement = conn.prepare(
                    "SELECT * FROM scheduled_task_runs ORDER BY started_at DESC, rowid DESC LIMIT ?1",
                )?;
                let rows = statement
                    .query_map(params![limit], read_run)?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(rows)
            }
        })
    }

    /// Runs still marked running (after a restart, so watchers can reattach).
    pub fn running_scheduled_runs(&self) -> Result<Vec<ScheduledTaskRun>> {
        self.with(|conn| {
            let mut statement = conn.prepare(
                "SELECT * FROM scheduled_task_runs WHERE status = 'running'
                 ORDER BY started_at ASC",
            )?;
            let rows = statement
                .query_map([], read_run)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn new_task(name: &str) -> NewScheduledTask {
        NewScheduledTask {
            name: name.into(),
            prompt: "检查 CI 并总结".into(),
            project_space_id: Some("space_1".into()),
            project_name: Some("nia".into()),
            project_path: Some("/tmp/nia".into()),
            device_id: None,
            device_name: None,
            thread_mode: ScheduledThreadMode::NewThread,
            workspace: ScheduledWorkspace::Root,
            model: None,
            schedule: ScheduleSpec::Interval { every_minutes: 30 },
            webhook_secret: None,
            enabled: true,
            bot_id: None,
        }
    }

    #[test]
    fn create_list_edit_toggle_delete() {
        let store = BotStore::open_in_memory().unwrap();
        let task = store.create_scheduled_task(&new_task("早报")).unwrap();
        assert!(task.id.starts_with("st_"));
        assert!(task.next_run_at.is_some());
        assert_eq!(task.run_count, 0);
        assert_eq!(store.scheduled_tasks().unwrap().len(), 1);

        // Editing only the name keeps the pending slot.
        let pending = task.next_run_at.unwrap();
        let edited = store
            .update_scheduled_task(
                &task.id,
                &ScheduledTaskPatch {
                    name: "早报（改）".into(),
                    prompt: task.prompt.clone(),
                    project_space_id: task.project_space_id.clone(),
                    project_name: task.project_name.clone(),
                    project_path: task.project_path.clone(),
                    device_id: None,
                    device_name: None,
                    thread_mode: ScheduledThreadMode::NewThread,
                    workspace: ScheduledWorkspace::Root,
                    model: None,
                    schedule: task.schedule.clone(),
                    webhook_secret: None,
                },
            )
            .unwrap();
        assert_eq!(edited.name, "早报（改）");
        assert_eq!(edited.next_run_at, Some(pending));

        // Changing the schedule recomputes the slot.
        let moved = store
            .update_scheduled_task(
                &task.id,
                &ScheduledTaskPatch {
                    name: edited.name.clone(),
                    prompt: edited.prompt.clone(),
                    project_space_id: None,
                    project_name: None,
                    project_path: None,
                    device_id: None,
                    device_name: None,
                    thread_mode: ScheduledThreadMode::NewThread,
                    workspace: ScheduledWorkspace::Root,
                    model: None,
                    schedule: ScheduleSpec::Interval { every_minutes: 60 },
                    webhook_secret: None,
                },
            )
            .unwrap();
        assert_ne!(moved.next_run_at, Some(pending));
        assert!(moved.project_space_id.is_none());

        // Pausing clears the slot; resuming sets a fresh one.
        let paused = store.set_scheduled_task_enabled(&task.id, false).unwrap();
        assert!(!paused.enabled);
        assert!(paused.next_run_at.is_none());
        assert!(store.due_scheduled_tasks(Utc::now() + chrono::Duration::days(1)).unwrap().is_empty());
        let resumed = store.set_scheduled_task_enabled(&task.id, true).unwrap();
        assert!(resumed.enabled);
        assert!(resumed.next_run_at.is_some());

        assert!(store.delete_scheduled_task(&task.id).unwrap());
        assert!(store.scheduled_tasks().unwrap().is_empty());
    }

    #[test]
    fn validation_rejects_empty_fields_and_bad_schedules() {
        let store = BotStore::open_in_memory().unwrap();
        let mut empty_name = new_task("  ");
        empty_name.name = "  ".into();
        assert!(store.create_scheduled_task(&empty_name).is_err());
        let mut empty_prompt = new_task("x");
        empty_prompt.prompt = " ".into();
        assert!(store.create_scheduled_task(&empty_prompt).is_err());
        let mut bad = new_task("x");
        bad.schedule = ScheduleSpec::Interval { every_minutes: 0 };
        assert!(store.create_scheduled_task(&bad).is_err());
        let mut daily = new_task("每日");
        daily.schedule = ScheduleSpec::Daily { time: "09:00".into(), days: vec![0, 1] };
        let created = store.create_scheduled_task(&daily).unwrap();
        assert_eq!(created.schedule, daily.schedule);
    }

    #[test]
    fn due_tasks_respect_slot_and_in_flight_runs() {
        let store = BotStore::open_in_memory().unwrap();
        let task = store.create_scheduled_task(&new_task("tick")).unwrap();
        assert!(store.due_scheduled_tasks(Utc::now()).unwrap().is_empty());
        let later = Utc::now() + chrono::Duration::hours(2);
        let due = store.due_scheduled_tasks(later).unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].id, task.id);

        let run = store
            .start_scheduled_run(&NewScheduledRun {
                task_id: task.id.clone(),
                trigger: "schedule".into(),
                chat_id: Some("chat_1".into()),
                scheduled_for: task.next_run_at,
            })
            .unwrap();
        assert_eq!(run.status, ScheduledRunStatus::Running);
        assert!(store.scheduled_task_running(&task.id).unwrap());
        // While the run is in flight the task is not due again.
        assert!(store.due_scheduled_tasks(later).unwrap().is_empty());

        let done = store
            .finish_scheduled_run(&run.id, ScheduledRunStatus::Ok, Some("全部通过"), None)
            .unwrap()
            .unwrap();
        assert_eq!(done.status, ScheduledRunStatus::Ok);
        assert!(done.finished_at.is_some());
        let listed = store.scheduled_task(&task.id).unwrap().unwrap();
        assert_eq!(listed.run_count, 1);
        assert_eq!(listed.last_run_status, Some(ScheduledRunStatus::Ok));
        assert_eq!(listed.last_run_summary.as_deref(), Some("全部通过"));
        // A finished run is not overwritten by a late finish.
        let again = store
            .finish_scheduled_run(&run.id, ScheduledRunStatus::Failed, None, Some("late"))
            .unwrap()
            .unwrap();
        assert_eq!(again.status, ScheduledRunStatus::Ok);
        let runs = store.scheduled_runs(Some(&task.id), 10).unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].chat_id.as_deref(), Some("chat_1"));
        assert!(store.running_scheduled_runs().unwrap().is_empty());
    }

    #[test]
    fn tasks_are_scoped_to_the_bot_that_created_them() {
        let store = BotStore::open_in_memory().unwrap();
        let form = store.create_scheduled_task(&new_task("表单")).unwrap();
        assert!(form.bot_id.is_none());
        let mut owned = new_task("Bot 的");
        owned.bot_id = Some("bot_1".into());
        let bot_task = store.create_scheduled_task(&owned).unwrap();
        assert_eq!(bot_task.bot_id.as_deref(), Some("bot_1"));
        let ids = |rows: Vec<ScheduledTask>| rows.into_iter().map(|task| task.id).collect::<Vec<_>>();
        assert_eq!(ids(store.scheduled_tasks_for_bot("bot_1").unwrap()), vec![bot_task.id.clone()]);
        assert!(store.scheduled_tasks_for_bot("bot_2").unwrap().is_empty());
        // The person's list still shows both; an edit keeps the owner.
        assert_eq!(store.scheduled_tasks().unwrap().len(), 2);
        let edited = store
            .update_scheduled_task(
                &bot_task.id,
                &ScheduledTaskPatch {
                    name: "改名".into(),
                    prompt: bot_task.prompt.clone(),
                    project_space_id: None,
                    project_name: None,
                    project_path: None,
                    device_id: None,
                    device_name: None,
                    thread_mode: ScheduledThreadMode::NewThread,
                    workspace: ScheduledWorkspace::Root,
                    model: None,
                    schedule: bot_task.schedule.clone(),
                    webhook_secret: None,
                },
            )
            .unwrap();
        assert_eq!(edited.name, "改名");
        assert_eq!(edited.bot_id.as_deref(), Some("bot_1"));
        assert_eq!(ids(store.scheduled_tasks_for_bot("bot_1").unwrap()), vec![bot_task.id.clone()]);
        // Old ledgers get the new column on open; rows without it read as None.
        assert!(store.delete_scheduled_task(&bot_task.id).unwrap());
        assert!(store.scheduled_tasks_for_bot("bot_1").unwrap().is_empty());
    }

    #[test]
    fn webhook_tasks_keep_token_and_secret_across_edits() {
        let store = BotStore::open_in_memory().unwrap();
        let mut webhook = new_task("hook");
        webhook.schedule = ScheduleSpec::Webhook {
            endpoint_token: String::new(),
            signature: None,
            max_delivery_age_minutes: None,
            dedupe: None,
            filters: vec![],
        };
        // A signature check without a secret is rejected.
        webhook.schedule = match &webhook.schedule {
            ScheduleSpec::Webhook { endpoint_token, max_delivery_age_minutes, dedupe, filters, .. } => {
                ScheduleSpec::Webhook {
                    endpoint_token: endpoint_token.clone(),
                    signature: Some(nia_proto::bot::WebhookSignature {
                        header: "X-Sig".into(),
                        prefix: "sha256=".into(),
                        encoding: nia_proto::bot::WebhookSignatureEncoding::Hex,
                    }),
                    max_delivery_age_minutes: max_delivery_age_minutes.clone(),
                    dedupe: dedupe.clone(),
                    filters: filters.clone(),
                }
            }
            other => other.clone(),
        };
        assert!(store.create_scheduled_task(&webhook).is_err());
        webhook.webhook_secret = Some("s3cret".into());
        let created = store.create_scheduled_task(&webhook).unwrap();
        assert!(created.next_run_at.is_none());
        let ScheduleSpec::Webhook { endpoint_token, .. } = &created.schedule else {
            panic!("expected webhook schedule");
        };
        let token = endpoint_token.clone();
        assert!(!token.is_empty());
        let shown = created.webhook.clone().expect("webhook info");
        assert_eq!(shown.path, format!("/api/hooks/scheduled-task/{token}"));
        assert!(shown.has_secret);
        assert_eq!(store.scheduled_task_webhook_secret(&created.id).unwrap().as_deref(), Some("s3cret"));
        assert_eq!(
            store.scheduled_task_by_webhook_token(&token).unwrap().map(|t| t.id),
            Some(created.id.clone())
        );

        // Editing with an empty token + empty secret keeps both.
        let edited = store
            .update_scheduled_task(
                &created.id,
                &ScheduledTaskPatch {
                    name: "hook2".into(),
                    prompt: created.prompt.clone(),
                    project_space_id: created.project_space_id.clone(),
                    project_name: created.project_name.clone(),
                    project_path: created.project_path.clone(),
                    device_id: None,
                    device_name: None,
                    thread_mode: created.thread_mode,
                    workspace: created.workspace.clone(),
                    model: None,
                    schedule: match &created.schedule {
                        ScheduleSpec::Webhook { signature, .. } => ScheduleSpec::Webhook {
                            endpoint_token: String::new(),
                            signature: signature.clone(),
                            max_delivery_age_minutes: None,
                            dedupe: None,
                            filters: vec![],
                        },
                        other => other.clone(),
                    },
                    webhook_secret: None,
                },
            )
            .unwrap();
        assert_eq!(edited.name, "hook2");
        assert!(edited.webhook.as_ref().unwrap().has_secret);
        assert_eq!(store.scheduled_task_webhook_secret(&created.id).unwrap().as_deref(), Some("s3cret"));
        let ScheduleSpec::Webhook { endpoint_token: kept, .. } = &edited.schedule else {
            panic!("expected webhook schedule");
        };
        assert_eq!(kept, &token);

        // Replay keys block duplicates inside the window.
        assert!(!store.claim_webhook_replay(&created.id, "evt-1", 3600).unwrap());
        assert!(store.claim_webhook_replay(&created.id, "evt-1", 3600).unwrap());
        assert!(!store.claim_webhook_replay(&created.id, "evt-2", 3600).unwrap());
    }

    #[test]
    fn reused_chat_survives_name_edit_and_resets_on_workspace_change() {
        let store = BotStore::open_in_memory().unwrap();
        let mut new = new_task("thread");
        new.thread_mode = ScheduledThreadMode::Continue;
        let task = store.create_scheduled_task(&new).unwrap();
        store.set_scheduled_task_chat(&task.id, Some("chat_1")).unwrap();
        let mut patch_fields = ScheduledTaskPatch {
            name: "renamed".into(),
            prompt: task.prompt.clone(),
            project_space_id: task.project_space_id.clone(),
            project_name: task.project_name.clone(),
            project_path: task.project_path.clone(),
            device_id: None,
            device_name: None,
            thread_mode: ScheduledThreadMode::Continue,
            workspace: ScheduledWorkspace::Root,
            model: None,
            schedule: task.schedule.clone(),
            webhook_secret: None,
        };
        let same = store.update_scheduled_task(&task.id, &patch_fields).unwrap();
        assert_eq!(same.chat_id.as_deref(), Some("chat_1"));
        patch_fields.workspace = ScheduledWorkspace::ExistingWorktree { worktree_path: "/tmp/wt".into() };
        let moved = store.update_scheduled_task(&task.id, &patch_fields).unwrap();
        assert!(moved.chat_id.is_none());
        assert_eq!(moved.workspace, patch_fields.workspace);
    }
}
