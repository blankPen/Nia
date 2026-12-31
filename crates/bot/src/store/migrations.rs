use rusqlite::{Connection, TransactionBehavior};

use super::{Result, StoreError, prepare_legacy_schema};

const SCHEMA_VERSION: u32 = 2;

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
        }
        1 => {}
        SCHEMA_VERSION => {}
        _ => {
            return Err(StoreError::Invalid(format!(
                "Bot ledger schema {version} is not supported; use a newer engine"
            )));
        }
    }
    if version < 2 {
        transaction.execute_batch(
            "CREATE TABLE IF NOT EXISTS bot_ticket_sequence (
                singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
                last_number INTEGER NOT NULL
             );
             INSERT OR IGNORE INTO bot_ticket_sequence
                SELECT 1, COALESCE(MAX(number), 0)
                FROM (
                    SELECT number FROM tickets
                    UNION ALL
                    SELECT CAST(substr(ticket_id, 5) AS INTEGER) FROM (
                        SELECT ticket_id FROM bot_suggestions
                        UNION ALL SELECT ticket_id FROM bot_request_items
                        UNION ALL SELECT ticket_id FROM bot_reports
                        UNION ALL SELECT ticket_id FROM ticket_events
                        UNION ALL SELECT ticket_id FROM ticket_dispatches
                        UNION ALL SELECT ticket_id FROM bot_worktrees
                        UNION ALL SELECT ticket_id FROM bot_triggers
                        UNION ALL SELECT ticket_id FROM bot_delivery
                        UNION ALL SELECT ticket_id FROM bot_delivery_events
                    ) WHERE ticket_id GLOB 'NIA-[0-9]*'
                );
             UPDATE bot_suggestions SET status = 'expired'
             WHERE status = 'pending' AND ticket_id IS NOT NULL AND NOT EXISTS (
                SELECT 1 FROM tickets
                WHERE tickets.id = bot_suggestions.ticket_id AND tickets.bot_id = bot_suggestions.bot_id
             );",
        )?;
        let has_base_sha = transaction.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('bot_worktrees') WHERE name = 'base_sha')",
            [],
            |row| row.get::<_, bool>(0),
        )?;
        if !has_base_sha {
            transaction.execute_batch("ALTER TABLE bot_worktrees ADD COLUMN base_sha TEXT;")?;
        }
        transaction.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    }
    transaction.commit()?;
    // Additive columns and tables (scheduled tasks, verified retry
    // bookkeeping) are applied on every open: an already-current ledger
    // still lacks columns added since its last migration.
    super::ensure_additive_columns(conn)?;
    super::scheduled::prepare(conn)?;
    super::prepare_verify_retries(conn)?;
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
    fn missing_legacy_ticket_keeps_its_number_reserved_without_live_suggestions() {
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join("bots.sqlite3");
        drop(BotStore::open(&path).unwrap());
        let legacy = Connection::open(&path).unwrap();
        legacy.pragma_update(None, "user_version", 1).unwrap();
        legacy.execute_batch(
            "DROP TABLE bot_ticket_sequence;
             INSERT INTO bot_suggestions
                (id, bot_id, ticket_id, title, reason, dedupe_key, created_at, expires_at, updated_at)
             VALUES ('stale', 'bot_1', 'NIA-95', 'missing', '', 'old', 1, 9999999999, 1);",
        ).unwrap();
        drop(legacy);
        let upgraded = BotStore::open(&path).unwrap();
        upgraded.upsert_bot(&bot("bot_1", "Desk")).unwrap();
        assert_eq!(upgraded.create_ticket(&ticket("new")).unwrap().number, 96);
        assert_eq!(upgraded.suggestions("bot_1").unwrap()[0].status, "expired");
    }

    #[test]
    fn current_version_ledger_picks_up_additive_changes_on_open() {
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join("bots.sqlite3");
        drop(BotStore::open(&path).unwrap());
        let raw = Connection::open(&path).unwrap();
        let version: u32 = raw
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, 2);
        raw.execute_batch(
            "ALTER TABLE bot_outbox DROP COLUMN activity_trace;
             ALTER TABLE bot_outbox DROP COLUMN activity_ticket;
             ALTER TABLE bots DROP COLUMN auto_merge_pr;
             DROP TABLE bot_merge_reviews;",
        )
        .unwrap();
        let missing: i64 = raw
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE name = 'bot_merge_reviews'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(missing, 0);
        drop(raw);
        let reopened = BotStore::open(&path).unwrap();
        assert!(reopened.due_outbox(chrono::Utc::now(), 10).unwrap().is_empty());
        assert!(reopened.bots().unwrap().is_empty());
        let restored: i64 = reopened
            .with(|conn| {
                Ok(conn.query_row(
                    "SELECT count(*) FROM sqlite_master WHERE name = 'bot_merge_reviews'",
                    [],
                    |row| row.get(0),
                )?)
            })
            .unwrap();
        assert_eq!(restored, 1);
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
