use rusqlite::{Connection, TransactionBehavior};

use super::{Result, StoreError, prepare_legacy_schema};

const SCHEMA_VERSION: u32 = 1;

pub(super) fn prepare(conn: &Connection) -> Result<()> {
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    let transaction = rusqlite::Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let version =
        transaction.pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))?;
    match version {
        0 => {
            transaction.execute_batch(
                "DROP VIEW IF EXISTS current_bot_verified_notices;
                 DROP VIEW IF EXISTS current_bot_verified_notices_v2;",
            )?;
            prepare_legacy_schema(&transaction)?;
            transaction.execute_batch(
                "UPDATE tickets SET control_stage = CASE status
                    WHEN 'todo' THEN 'queued'
                    WHEN 'done' THEN 'closed'
                    WHEN 'cancelled' THEN 'closed'
                    ELSE 'open' END
                 WHERE control_stage != CASE status
                    WHEN 'todo' THEN 'queued'
                    WHEN 'done' THEN 'closed'
                    WHEN 'cancelled' THEN 'closed'
                    ELSE 'open' END;
                 CREATE TRIGGER IF NOT EXISTS bot_ticket_control_stage_update
                 BEFORE UPDATE OF status, control_stage ON tickets
                 WHEN NEW.control_stage != CASE NEW.status
                    WHEN 'todo' THEN 'queued'
                    WHEN 'done' THEN 'closed'
                    WHEN 'cancelled' THEN 'closed'
                    ELSE 'open' END
                 BEGIN
                    SELECT RAISE(ABORT, 'ticket status and control stage disagree');
                 END;",
            )?;
            transaction.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        SCHEMA_VERSION => {}
        _ => {
            return Err(StoreError::Invalid(format!(
                "Bot ledger schema {version} is not supported; use a newer engine"
            )));
        }
    }
    transaction.commit()?;
    // Additive tables (scheduled tasks) are created on every open.
    super::scheduled::prepare(conn)?;
    let _ = conn.pragma_update(None, "journal_mode", "WAL");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BotStore;
    use crate::store::tests::{bot, ticket};
    use nia_proto::bot::{ControlStage, TicketCompletionPolicy, TicketStatus};

    #[test]
    fn upgrades_a_legacy_ledger_and_preserves_the_paused_ticket_on_reopen() {
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join("bots.sqlite3");
        let store = BotStore::open(&path).unwrap();
        store.upsert_bot(&bot("bot_1", "Desk")).unwrap();
        let mut pending = ticket("Legacy delivery");
        pending.completion_policy = TicketCompletionPolicy::VerifiedPullRequest;
        let pending = store.create_ticket(&pending).unwrap();
        drop(store);

        let legacy = Connection::open(&path).unwrap();
        legacy.pragma_update(None, "user_version", 0).unwrap();
        legacy
            .execute_batch("DROP TRIGGER bot_ticket_control_stage_update;")
            .unwrap();
        legacy
            .execute(
                "UPDATE tickets SET status = 'waiting', goal_revision = 0,
            need_kind = 'unblock', need_note = '核对旧任务', paused = 1 WHERE id = ?1",
                [&pending.id],
            )
            .unwrap();
        legacy
            .execute_batch(
                "DELETE FROM bot_outcome_goals; DROP VIEW current_bot_verified_notices_v2;",
            )
            .unwrap();
        drop(legacy);

        let store = BotStore::open(&path).unwrap();
        let upgraded = store.ticket(&pending.id).unwrap().unwrap();
        assert_eq!(upgraded.status, TicketStatus::Waiting);
        assert_eq!(upgraded.control_stage, ControlStage::Open);
        assert_eq!(upgraded.goal_revision, 1);
        assert!(upgraded.paused);
        assert_eq!(upgraded.need.as_ref().unwrap().note, "核对旧任务");
        assert!(store.due_verified_notices().unwrap().is_empty());
        let second = BotStore::open(&path).unwrap();
        assert_eq!(second.ticket(&pending.id).unwrap().unwrap(), upgraded);
        let schema = Connection::open(&path).unwrap();
        assert!(
            schema
                .execute(
                    "UPDATE tickets SET status = 'done' WHERE id = ?1",
                    [&pending.id]
                )
                .is_err()
        );
        assert_eq!(
            schema
                .pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
                .unwrap(),
            SCHEMA_VERSION
        );
    }

    #[test]
    fn newer_ledgers_are_not_accepted_by_an_older_migrator() {
        let conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "user_version", SCHEMA_VERSION + 1)
            .unwrap();
        assert!(matches!(prepare(&conn), Err(StoreError::Invalid(_))));
        let tables: u32 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(tables, 0);
    }

    #[test]
    fn failed_migration_keeps_the_old_schema_and_version() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE VIEW current_bot_verified_notices AS SELECT 1;
             CREATE TABLE current_bot_verified_notices_v2 (conflicting_schema);",
        )
        .unwrap();
        assert!(prepare(&conn).is_err());
        let prior: u32 = conn
            .query_row("SELECT * FROM current_bot_verified_notices", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(prior, 1);
        let version: u32 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, 0);
    }
}
