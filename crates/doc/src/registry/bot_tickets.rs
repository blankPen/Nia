//! Ticket summaries mirrored into the synced registry so every device can
//! show a Bot's tickets (its running worker sessions included) beside the
//! Bot row itself.
//!
//! Only the board's summary travels: the ticket's brief, request, result and
//! audit trail stay in the owning device's ledger, and so do its workers.
//! The row is per-field LWW; only the owning device writes it. A peer edits
//! the ticket by forwarding the call to that device (`targetDeviceId`), so
//! the change lands in the ledger and comes back here as a new row.

use super::*;

use nia_proto::bot::TicketSummary;

/// Registry kind for synced ticket summary rows.
pub const KIND_BOT_TICKETS: &str = "botTickets";

/// The registry row id for one ticket: `botId/ticketId`, because a ticket id
/// (`tk-3`) is only unique within the ledger that minted it.
pub fn bot_ticket_row_id(bot_id: &str, ticket_id: &str) -> String {
    format!("{bot_id}/{ticket_id}")
}

impl RegistryDoc {
    /// Publish one ticket summary into the synced registry. Called by the
    /// owning device whenever its tickets change.
    pub fn sync_bot_ticket(&mut self, ticket: &TicketSummary) {
        let row_id = bot_ticket_row_id(&ticket.bot_id, &ticket.id);
        let mut set: BTreeMap<String, Value> = BTreeMap::new();
        set.insert("id".into(), json!(ticket.id));
        set.insert("botId".into(), json!(ticket.bot_id));
        set.insert("number".into(), json!(ticket.number));
        set.insert("title".into(), json!(ticket.title));
        set.insert("status".into(), json!(ticket.status));
        set.insert("alias".into(), json!(ticket.alias));
        set.insert("needKind".into(), json!(ticket.need_kind));
        set.insert("pullRequest".into(), json!(ticket.pull_request));
        set.insert("workerChatId".into(), json!(ticket.worker_chat_id));
        set.insert("archived".into(), json!(ticket.archived));
        set.insert("updatedAt".into(), json!(ticket.updated_at));
        set.insert("deviceId".into(), json!(self.device_id()));
        self.write(KIND_BOT_TICKETS, &row_id, OpKind::Upsert, set);
    }

    /// Tombstone a ticket row this device removed.
    pub fn remove_bot_ticket(&mut self, bot_id: &str, ticket_id: &str) {
        let row_id = bot_ticket_row_id(bot_id, ticket_id);
        self.delete_row_ops(&[(KIND_BOT_TICKETS, row_id.as_str())]);
    }

    /// Every live ticket summary in the registry (this device's own and
    /// peers'). Rows from peers carry `device_id` of the device that owns the
    /// Bot's ledger.
    pub fn synced_bot_tickets(&self) -> Vec<TicketSummary> {
        self.read_cached::<TicketSummary, TicketSummary>(KIND_BOT_TICKETS, |ticket| ticket)
    }
}
