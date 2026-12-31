//! Scheduled tasks: a person's own periodic agent runs.
//!
//! Two tables in the Bot ledger: `scheduled_tasks` (what to run, where, and
//! when next) and `scheduled_task_runs` (one row per execution, with the
//! chat it ran in, its status and its result). The engine's supervisor reads
//! due tasks and writes run rows; the UI reads both through RPC.

use chrono::{DateTime, TimeZone, Utc};
use nia_proto::bot::{
    ScheduleSpec, ScheduledRunStatus, ScheduledTask, ScheduledTaskRun,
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
    pub schedule: ScheduleSpec,
    pub enabled: bool,
}

/// What editing a task may change.
#[derive(Debug, Clone)]
pub struct ScheduledTaskPatch {
    pub name: String,
    pub prompt: String,
    pub project_space_id: Option<String>,
    pub project_name: Option<String>,
    pub project_path: Option<String>,
    pub schedule: ScheduleSpec,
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
            ON scheduled_tasks(enabled, next_run_at);",
    )?;
    Ok(())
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
    new.schedule.validate().map_err(StoreError::Invalid)?;
    Ok(())
}

fn read_task(row: &rusqlite::Row<'_>) -> rusqlite::Result<ScheduledTask> {
    let schedule_json: String = row.get("schedule_json")?;
    let schedule: ScheduleSpec = serde_json::from_str(&schedule_json)
        .unwrap_or(ScheduleSpec::Interval { every_minutes: 60 });
    let last_run_status: Option<String> = row.get("last_run_status").ok().flatten();
    let run_count: i64 = row.get("run_count").ok().flatten().unwrap_or(0);
    Ok(ScheduledTask {
        id: row.get("id")?,
        name: row.get("name")?,
        prompt: row.get("prompt")?,
        project_space_id: row.get("project_space_id")?,
        project_name: row.get("project_name")?,
        project_path: row.get("project_path")?,
        schedule,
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

    pub fn create_scheduled_task(&self, new: &NewScheduledTask) -> Result<ScheduledTask> {
        normalize_new(new)?;
        let id = crate::ids::new_scheduled_task_id();
        let now = Utc::now();
        let schedule_json = serde_json::to_string(&new.schedule)
            .map_err(|error| StoreError::Invalid(error.to_string()))?;
        let next_run_at = new.enabled.then(|| new.schedule.next_after(now)).flatten();
        let name = new.name.trim().to_owned();
        let prompt = new.prompt.trim().to_owned();
        self.with(|conn| {
            conn.execute(
                "INSERT INTO scheduled_tasks (id, name, prompt, project_space_id, project_name,
                     project_path, schedule_json, enabled, next_run_at, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10)",
                params![
                    id,
                    name,
                    prompt,
                    new.project_space_id,
                    new.project_name,
                    new.project_path,
                    schedule_json,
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
    /// the pending slot (so fixing a typo never pushes the run back).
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
            schedule: patch.schedule.clone(),
            enabled: true,
        };
        normalize_new(&probe)?;
        let now = Utc::now();
        let schedule_json = serde_json::to_string(&patch.schedule)
            .map_err(|error| StoreError::Invalid(error.to_string()))?;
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
                    ))
                })
                .optional()?;
            let Some((old_schedule, enabled, old_next)) = existing else {
                return Err(StoreError::NoSuchTicket(id.to_owned()));
            };
            let same_schedule = old_schedule == schedule_json;
            let next_run_at = if !enabled {
                None
            } else if same_schedule {
                old_next
                    .map(timestamp)
                    .or_else(|| patch.schedule.next_after(now))
            } else {
                patch.schedule.next_after(now)
            };
            transaction.execute(
                "UPDATE scheduled_tasks SET name = ?2, prompt = ?3, project_space_id = ?4,
                     project_name = ?5, project_path = ?6, schedule_json = ?7,
                     next_run_at = ?8, updated_at = ?9 WHERE id = ?1",
                params![
                    id,
                    name,
                    prompt,
                    patch.project_space_id,
                    patch.project_name,
                    patch.project_path,
                    schedule_json,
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
            schedule: ScheduleSpec::Interval { every_minutes: 30 },
            enabled: true,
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
                    schedule: task.schedule.clone(),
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
                    schedule: ScheduleSpec::Interval { every_minutes: 60 },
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
}
