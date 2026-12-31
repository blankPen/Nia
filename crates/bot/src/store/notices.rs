use crate::channel::{ChannelBinding, ChannelTurn};
use serde::Serialize;

use super::{
    BotStore, Connection, Need, NeedKind, NeedSource, OptionalExtension, Result, Ticket,
    TicketCompletionPolicy, TicketStatus, Utc, params, read_channel_turn_row, read_ticket_row,
};

#[derive(Debug, Clone)]
pub struct VerifiedNotice {
    pub id: i64,
    pub ticket_id: String,
    pub bot_id: String,
    pub notice_key: String,
    pub chat_id: Option<String>,
    pub message: String,
    pub channel_message: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelHealth {
    pub state: String,
    pub updated_at: i64,
}

pub(super) fn prepare_notices(conn: &Connection) -> Result<()> {
    let mut statement = conn.prepare("PRAGMA table_info(bot_verified_notices)")?;
    let columns = statement
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(statement);
    for (column, definition) in [
        ("goal_revision", "INTEGER NOT NULL DEFAULT -1"),
        ("control_revision", "INTEGER NOT NULL DEFAULT -1"),
        ("result_revision", "INTEGER NOT NULL DEFAULT -1"),
        ("need_kind", "TEXT"),
        ("need_source", "TEXT"),
        ("need_note", "TEXT"),
        ("need_question", "TEXT"),
        ("need_options", "TEXT"),
        ("channel_message", "TEXT NOT NULL DEFAULT ''"),
        ("dispatch_key", "TEXT"),
    ] {
        if !columns.iter().any(|name| name == column) {
            conn.execute_batch(&format!("ALTER TABLE bot_verified_notices ADD COLUMN {column} {definition}"))?;
        }
    }
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS bot_channel_health (
             binding_id TEXT PRIMARY KEY REFERENCES channel_bindings(id) ON DELETE CASCADE,
             state TEXT NOT NULL,
             binding_updated_at INTEGER NOT NULL,
             updated_at INTEGER NOT NULL
         );
         CREATE VIEW IF NOT EXISTS current_bot_verified_notices_v2 AS
         SELECT n.*, t.bot_id, b.home_chat_id
         FROM bot_verified_notices n JOIN tickets t ON t.id = n.ticket_id
         JOIN bots b ON b.id = t.bot_id
         WHERE t.completion_policy = 'verified-pull-request' AND t.archived = 0
           AND t.goal_revision = n.goal_revision AND t.control_revision = n.control_revision
           AND t.result_revision = n.result_revision
           AND ((n.dispatch_key IS NOT NULL AND t.status = 'running' AND t.paused = 0
                 AND EXISTS(SELECT 1 FROM ticket_dispatches d WHERE d.attempt_key = n.dispatch_key
                      AND d.ticket_id = t.id AND d.state = 'dispatched' AND d.worker_chat_id = t.worker_chat_id))
             OR (n.dispatch_key IS NULL AND n.need_kind IS NULL AND t.status = 'done')
             OR (n.dispatch_key IS NULL AND t.status = 'waiting'
                AND (t.paused = 0 OR (n.need_kind = 'unblock' AND n.need_source = 'delivery'))
                AND t.need_kind = n.need_kind
                AND COALESCE(t.need_source, 'session') = n.need_source
                AND t.need_note = n.need_note
                AND COALESCE(t.need_question, '') = n.need_question
                AND COALESCE(t.need_options, '[]') = n.need_options));",
    )?;
    Ok(())
}

pub(super) fn insert_verified_notice(conn: &Connection, ticket: &Ticket) -> Result<()> {
    use sha2::{Digest, Sha256};

    let (need, message, channel_message) = match ticket.status {
        TicketStatus::Done => {
            let Some(url) = ticket.result.as_ref().and_then(|result| {
                result.pull_request.as_deref().and_then(nia_proto::bot::real_pull_request_url)
            }) else {
                return Ok(());
            };
            let message = format!(
                "[交付已核验] {} · {}\nPR：{url}\n已核验当前提交及约定检查。委托到开 PR，未自动合并。",
                ticket.id, bounded_title(&ticket.title),
            );
            (None, message, format!(
                "[交付已核验] {}\nPR：{url}\n已核验当前提交及约定检查。未自动合并。",
                ticket.id,
            ))
        }
        TicketStatus::Waiting => {
            let Some(need) = ticket.need.as_ref().filter(|need| {
                need.kind != NeedKind::External && !need.note.trim().is_empty()
                    && (!ticket.paused || (need.kind == NeedKind::Unblock && need.source == NeedSource::Delivery))
            }) else {
                return Ok(());
            };
            let next = match need.kind {
                NeedKind::Input => "请打开工单，在原会话回答待确认的问题。",
                NeedKind::Approval => "请打开工单，查看原会话中的权限请求。",
                NeedKind::Review => "请打开工单核对当前原因，再决定是否继续或停止。",
                NeedKind::Unblock => "请打开工单检查阻塞原因，再决定如何恢复。",
                NeedKind::External => unreachable!(),
            };
            let detail = if need.source == NeedSource::Delivery {
                format!("{}\n{next}", need.note)
            } else {
                next.to_owned()
            };
            (
                Some(need),
                format!("[交付需要确认] {} · {}\n{detail}", ticket.id, bounded_title(&ticket.title)),
                if ticket.paused { String::new() } else { format!("[交付需要确认] {}\n{next}", ticket.id) },
            )
        }
        _ => return Ok(()),
    };
    let identity = serde_json::to_vec(&(
        ticket.goal_revision,
        ticket.control_revision,
        need.map(|need| (
            need.kind, need.source, &need.note, &need.question, &need.options,
        )),
    )).map_err(|error| super::StoreError::Invalid(error.to_string()))?;
    let key = format!("v2:{:x}", Sha256::digest(identity));
    let options = need.map(|need| serde_json::to_string(&need.options).unwrap_or_else(|_| "[]".into()));
    conn.execute(
        "INSERT INTO bot_verified_notices
             (ticket_id, notice_key, message, goal_revision, control_revision, result_revision,
              need_kind, need_source, need_note, need_question, need_options, channel_message)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
         ON CONFLICT(ticket_id, notice_key) DO UPDATE SET
             result_revision = excluded.result_revision, message = excluded.message,
             channel_message = excluded.channel_message
         WHERE bot_verified_notices.delivered = 0",
        params![
            ticket.id, key, message, ticket.goal_revision, ticket.control_revision,
            ticket.result_revision, need.map(|need| need.kind.as_str()),
            need.map(|need| need.source.as_str()), need.map(|need| &need.note),
            need.map(|need| need.question.as_deref().unwrap_or_default()), options, channel_message,
        ],
    )?;
    Ok(())
}

fn bounded_title(title: &str) -> String {
    title.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(100).collect()
}

fn read_notice(row: &rusqlite::Row<'_>) -> rusqlite::Result<VerifiedNotice> {
    Ok(VerifiedNotice {
        id: row.get("id")?,
        ticket_id: row.get("ticket_id")?,
        bot_id: row.get("bot_id")?,
        notice_key: row.get("notice_key")?,
        chat_id: row.get("home_chat_id")?,
        message: row.get("message")?,
        channel_message: row.get("channel_message")?,
    })
}

impl BotStore {
    pub fn queue_quiet_worker_notice(&self, dispatch_key: &str) -> Result<bool> {
        self.with(|conn| {
            let note = "工单较长时间没有新的执行记录。原 worker 仍占用这张工单，没有启动第二个 worker；请打开工单查看。";
            Ok(conn.execute(
                "INSERT OR IGNORE INTO bot_verified_notices
                    (ticket_id, notice_key, message, channel_message,
                     goal_revision, control_revision, result_revision, dispatch_key)
                 SELECT t.id, ?2, '[执行进度未确认] ' || t.id || char(10) || ?3, '',
                        t.goal_revision, t.control_revision, t.result_revision, d.attempt_key
                 FROM ticket_dispatches d JOIN tickets t ON t.id = d.ticket_id
                 WHERE d.attempt_key = ?1 AND d.state = 'dispatched' AND d.worker_chat_id = t.worker_chat_id
                   AND t.completion_policy = 'verified-pull-request'
                   AND t.status = 'running' AND t.paused = 0 AND t.archived = 0",
                params![dispatch_key, format!("quiet:{dispatch_key}"), note],
            )? == 1)
        })
    }

    pub fn due_verified_notices(&self) -> Result<Vec<VerifiedNotice>> {
        self.with(|conn| {
            let mut query = conn.prepare(
                "SELECT * FROM current_bot_verified_notices_v2 WHERE delivered = 0 ORDER BY id LIMIT 20",
            )?;
            Ok(query.query_map([], read_notice)?.collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn pending_verified_notices(&self) -> Result<Vec<(i64, String, String)>> {
        Ok(self.due_verified_notices()?.into_iter().filter_map(|notice| {
            Some((notice.id, notice.chat_id?, notice.message))
        }).collect())
    }

    pub fn current_verified_notice(&self, id: i64) -> Result<Option<VerifiedNotice>> {
        self.with(|conn| Ok(conn.query_row(
            "SELECT * FROM current_bot_verified_notices_v2 WHERE id = ?1", [id], read_notice,
        ).optional()?))
    }

    pub fn queue_verified_need_notice(&self, ticket: &Ticket, need: &Need) -> Result<()> {
        if need.kind == NeedKind::External || need.note.is_empty() {
            return Ok(());
        }
        self.with(|conn| {
            let current = conn.query_row(
                "SELECT * FROM tickets WHERE id = ?1", [&ticket.id], read_ticket_row,
            ).optional()?;
            if let Some(current) = current.filter(|current| {
                current.completion_policy == TicketCompletionPolicy::VerifiedPullRequest
                    && current.status == TicketStatus::Waiting
                    && !current.paused
                    && !current.archived
                    && current.goal_revision == ticket.goal_revision
                    && current.control_revision == ticket.control_revision
                    && current.result_revision == ticket.result_revision
                    && current.attempt == ticket.attempt
                    && current.worker_chat_id == ticket.worker_chat_id
                    && current.need.as_ref() == Some(need)
            }) {
                insert_verified_notice(conn, &current)?;
            }
            Ok(())
        })
    }

    pub fn settle_verified_notice(&self, id: i64) -> Result<()> {
        self.with(|conn| {
            conn.execute("UPDATE bot_verified_notices SET delivered = 1 WHERE id = ?1", [id])?;
            Ok(())
        })
    }

    pub fn legacy_verified_dm_origin(&self, bot_id: &str, ticket_id: &str) -> Result<Option<ChannelTurn>> {
        self.with(|conn| Ok(conn.query_row(
            "SELECT c.queued_id, c.chat_id, c.bot_id, c.binding_id, c.conversation_id, c.thread_id,
                    c.topic_id, c.external_message_id, c.sender_id, c.created_at, c.replied_at
             FROM topic_bindings t
             JOIN channel_turns c ON c.bot_id = t.bot_id AND c.binding_id = t.binding_id
                 AND c.conversation_id = t.conversation_id AND c.external_message_id = t.origin_message_id
             JOIN bot_channel_reply_routes r ON r.message_id = c.queued_id AND r.binding_id = c.binding_id
                 AND r.conversation_id = c.conversation_id AND r.direct = 1
             WHERE t.bot_id = ?1 AND t.ticket_id = ?2
             ORDER BY c.created_at, c.queued_id LIMIT 1",
            params![bot_id, ticket_id], read_channel_turn_row,
        ).optional()?))
    }

    pub fn verified_notice_intake(&self, ticket_id: &str) -> Result<Option<crate::intake::Incoming>> {
        self.with(|conn| {
            let incoming: Option<String> = conn.query_row(
                "SELECT r.incoming FROM bot_request_items i JOIN bot_requests r ON r.id = i.request_id
                 WHERE i.ticket_id = ?1",
                [ticket_id], |row| row.get(0),
            ).optional()?;
            incoming.map(|incoming| serde_json::from_str(&incoming)
                .map_err(|error| super::StoreError::Invalid(error.to_string()))).transpose()
        })
    }

    pub fn channel_delivery_health(&self, binding_id: &str) -> Result<Option<ChannelHealth>> {
        self.with(|conn| Ok(conn.query_row(
            "SELECT h.state, h.updated_at FROM bot_channel_health h
             JOIN channel_bindings b ON b.id = h.binding_id AND h.binding_updated_at = b.updated_at
             WHERE h.binding_id = ?1",
            [binding_id],
            |row| Ok(ChannelHealth { state: row.get(0)?, updated_at: row.get(1)? }),
        ).optional()?))
    }

    pub fn dismiss_channel_delivery_health(&self, binding_id: &str) -> Result<()> {
        self.with(|conn| {
            let transaction = conn.transaction()?;
            let now = Utc::now().timestamp();
            transaction.execute(
                "UPDATE bot_outbox SET dead_lettered_at = COALESCE(dead_lettered_at, ?2),
                    last_error = COALESCE(last_error, 'channel-health-dismissed'),
                    claim_token = NULL, claimed_until = NULL
                 WHERE binding_id = ?1 AND delivered_at IS NULL AND dead_lettered_at IS NULL",
                params![binding_id, now],
            )?;
            transaction.execute("DELETE FROM bot_channel_health WHERE binding_id = ?1", [binding_id])?;
            transaction.commit()?;
            Ok(())
        })
    }

    pub fn park_channel_delivery(
        &self,
        item_id: i64,
        claim: &str,
        binding: &ChannelBinding,
        state: &str,
        attempts: u32,
    ) -> Result<bool> {
        self.with(|conn| {
            let transaction = conn.transaction()?;
            let now = Utc::now().timestamp();
            let terminal = state != "configuration";
            let changed = transaction.execute(
                "UPDATE bot_outbox SET attempts = ?4, last_error = ?5,
                    claim_token = NULL, claimed_until = NULL,
                    dead_lettered_at = CASE WHEN ?6 THEN ?7 ELSE NULL END
                 WHERE id = ?1 AND claim_token = ?2 AND binding_id = ?3 AND delivered_at IS NULL",
                params![item_id, claim, binding.id, attempts, state, terminal, now],
            )?;
            if changed == 1 {
                transaction.execute(
                    "INSERT INTO bot_channel_health(binding_id, state, binding_updated_at, updated_at)
                     SELECT id, ?2, ?3, ?4 FROM channel_bindings WHERE id = ?1
                     ON CONFLICT(binding_id) DO UPDATE SET state = excluded.state,
                     binding_updated_at = excluded.binding_updated_at, updated_at = excluded.updated_at
                     WHERE bot_channel_health.state != excluded.state
                        OR bot_channel_health.binding_updated_at != excluded.binding_updated_at",
                    params![binding.id, state, binding.updated_at.timestamp(), now],
                )?;
            }
            transaction.commit()?;
            Ok(changed == 1)
        })
    }

    pub fn resolve_channel_delivery_health(&self, binding_id: &str, requeue: bool) -> Result<()> {
        self.with(|conn| {
            let transaction = conn.transaction()?;
            if requeue {
                transaction.execute(
                    "UPDATE bot_outbox SET dead_lettered_at = NULL, last_error = NULL,
                        attempts = 0, next_attempt_at = ?2
                     WHERE binding_id = ?1 AND kind = 'verified-delivery'
                       AND delivered_at IS NULL AND last_error = 'delivery-exhausted'",
                    params![binding_id, Utc::now().timestamp()],
                )?;
            }
            transaction.execute(
                "DELETE FROM bot_channel_health WHERE binding_id = ?1
                   AND (?2 OR state = 'configuration')",
                params![binding_id, requeue],
            )?;
            transaction.commit()?;
            Ok(())
        })
    }

    pub fn clear_channel_delivery_health(&self, binding_id: &str) -> Result<()> {
        self.with(|conn| {
            conn.execute("DELETE FROM bot_channel_health WHERE binding_id = ?1", [binding_id])?;
            Ok(())
        })
    }

    pub fn retire_outbox(&self, id: i64, reason: &str) -> Result<()> {
        self.with(|conn| {
            conn.execute(
                "UPDATE bot_outbox SET last_error = ?2, claim_token = NULL, claimed_until = NULL,
                    dead_lettered_at = COALESCE(dead_lettered_at, ?3)
                 WHERE id = ?1 AND delivered_at IS NULL",
                params![id, reason, Utc::now().timestamp()],
            )?;
            Ok(())
        })
    }
}
