//! Durable transport receipts and the first accepted plan for each request.

use chrono::Utc;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};

use crate::store::{BotStore, Result, StoreError, TicketReceipt, claim_queued_in_tx, insert_ticket};
use crate::{InboundEvent, NewTicket, ProjectBinding, Ticket, TicketCompletionPolicy};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Origin {
    Desktop { device_id: String },
    Feishu(Box<InboundEvent>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerTarget {
    pub ticket_id: String,
    pub attempt: u8,
    pub result_revision: u64,
    pub goal_revision: u64,
    pub control_revision: u64,
}

impl WorkerTarget {
    pub fn from_ticket(ticket: &Ticket) -> Self {
        Self {
            ticket_id: ticket.id.clone(),
            attempt: ticket.attempt,
            result_revision: ticket.result_revision,
            goal_revision: ticket.goal_revision,
            control_revision: ticket.control_revision,
        }
    }

    pub fn allows(&self, ticket: &Ticket, chat_id: &str) -> bool {
        !ticket.status.is_closed() && !ticket.paused && !ticket.archived
            && ticket.worker_chat_id.as_deref() == Some(chat_id)
            && *self == Self::from_ticket(ticket)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Incoming {
    pub bot_id: String,
    pub chat_id: String,
    pub message_id: String,
    pub origin: Origin,
    pub text_fingerprint: String,
    pub text: String,
    pub attachments: Vec<String>,
    /// Projects this principal may name for this request.
    pub projects: Vec<ProjectBinding>,
    pub worker: Option<WorkerTarget>,
}

pub fn words_fingerprint(words: &str) -> String {
    format!("{:x}", Sha256::digest(words.trim().as_bytes()))
}

impl Incoming {
    pub fn source_key(&self) -> String {
        let key = match &self.origin {
            Origin::Desktop { .. } => ["desktop", &self.chat_id, "", &self.message_id],
            Origin::Feishu(event) => [
                "feishu",
                &event.binding_id,
                &event.reply_target.conversation_id,
                event.reply_target.message_id.as_deref().unwrap_or(&event.event_id),
            ],
        };
        key.map(|part| format!("{}:{part}", part.len())).concat()
    }

    fn same_principal(&self, other: &Self) -> bool {
        self.bot_id == other.bot_id
            && self.worker == other.worker
            && match (&self.origin, &other.origin) {
                (Origin::Desktop { device_id, .. }, Origin::Desktop { device_id: other, .. }) => {
                    device_id == other
                }
                (Origin::Feishu(event), Origin::Feishu(other)) => {
                    event.sender.id == other.sender.id && event.tenant_id == other.tenant_id
                }
                _ => false,
            }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub id: String,
    pub incoming: Incoming,
    pub plan_rev: u32,
    pub handed_off: bool,
    pub error: Option<String>,
}

impl Request {
    pub fn authorizes(&self, bot_id: &str, chat_id: &str, message_id: &str) -> bool {
        self.incoming.worker.is_none()
            && self.incoming.bot_id == bot_id
            && self.incoming.chat_id == chat_id
            && self.incoming.message_id == message_id
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Proposal {
    pub goal: String,
    pub scope: String,
    pub project: String,
    pub acceptance: String,
    /// Optional locator: an excerpt (from this or an earlier turn) that points
    /// at the user's words. Missing or paraphrased values never block a plan;
    /// the item is already traceable through `requestId`.
    #[serde(default)]
    pub source_ref: String,
    #[serde(default)]
    pub branch_slug: String,
    #[serde(default)]
    pub completion_policy: TicketCompletionPolicy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub item_id: String,
    pub proposal: Proposal,
    pub ticket_id: Option<String>,
}

pub(crate) fn prepare(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS bot_requests (
            id TEXT PRIMARY KEY,
            source_key TEXT NOT NULL UNIQUE,
            chat_id TEXT NOT NULL,
            message_id TEXT NOT NULL,
            incoming TEXT NOT NULL,
            channel INTEGER NOT NULL,
            received_at INTEGER NOT NULL,
            handed_off INTEGER NOT NULL DEFAULT 0,
            error TEXT,
            plan_rev INTEGER NOT NULL DEFAULT 0,
            UNIQUE(chat_id, message_id)
        );
        CREATE INDEX IF NOT EXISTS idx_bot_requests_pending
            ON bot_requests(channel, handed_off, received_at) WHERE error IS NULL;
        CREATE TABLE IF NOT EXISTS bot_request_items (
            item_id TEXT PRIMARY KEY,
            request_id TEXT NOT NULL REFERENCES bot_requests(id) ON DELETE CASCADE,
            ordinal INTEGER NOT NULL,
            proposal TEXT NOT NULL,
            ticket_id TEXT UNIQUE,
            UNIQUE(request_id, ordinal)
        );",
    )?;
    Ok(())
}

fn json<T: Serialize>(data: &T) -> Result<String> {
    serde_json::to_string(data).map_err(|error| StoreError::Invalid(error.to_string()))
}

fn from_json<T: DeserializeOwned>(row: &rusqlite::Row<'_>, column: usize) -> rusqlite::Result<T> {
    serde_json::from_str(&row.get::<_, String>(column)?).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(column, rusqlite::types::Type::Text, Box::new(error))
    })
}

const REQUEST_COLUMNS: &str = "id, incoming, plan_rev, handed_off, error";

fn read_request(row: &rusqlite::Row<'_>) -> rusqlite::Result<Request> {
    Ok(Request {
        id: row.get(0)?,
        incoming: from_json(row, 1)?,
        plan_rev: row.get(2)?,
        handed_off: row.get(3)?,
        error: row.get(4)?,
    })
}

fn read_item(row: &rusqlite::Row<'_>) -> rusqlite::Result<Item> {
    Ok(Item { item_id: row.get(0)?, proposal: from_json(row, 1)?, ticket_id: row.get(2)? })
}

fn load_by_id(conn: &Connection, id: &str) -> Result<Request> {
    conn.query_row(
        &format!("SELECT {REQUEST_COLUMNS} FROM bot_requests WHERE id = ?1"),
        [id],
        read_request,
    )
    .optional()?
    .ok_or_else(|| StoreError::Invalid("unknown request".into()))
}

fn load_items(conn: &Connection, id: &str) -> Result<Vec<Item>> {
    let mut statement = conn.prepare(
        "SELECT item_id, proposal, ticket_id FROM bot_request_items
         WHERE request_id = ?1 ORDER BY ordinal",
    )?;
    let rows = statement.query_map([id], read_item)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Match a project named by the Bot against the projects this request may use.
/// Accepts either the canonical `spaceId` or the alias shown on the board.
pub fn resolve_project<'a>(
    projects: &'a [ProjectBinding], wanted: &str,
) -> Option<&'a ProjectBinding> {
    let wanted = wanted.trim();
    if wanted.is_empty() {
        return None;
    }
    projects.iter().find(|project| project.space_id == wanted)
        .or_else(|| projects.iter().find(|project| project.alias.eq_ignore_ascii_case(wanted)))
}

impl BotStore {
    pub fn request_for_ticket(&self, ticket_id: &str) -> Result<Option<Request>> {
        self.with(|conn| {
            Ok(conn.query_row(
                "SELECT r.id, r.incoming, r.plan_rev, r.handed_off, r.error
                 FROM bot_request_items i JOIN bot_requests r ON r.id = i.request_id
                 WHERE i.ticket_id = ?1",
                [ticket_id],
                read_request,
            ).optional()?)
        })
    }

    pub fn accept_request(&self, incoming: &Incoming) -> Result<Request> {
        let key = incoming.source_key();
        self.with(|conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let existing = tx.query_row(
                &format!("SELECT {REQUEST_COLUMNS} FROM bot_requests WHERE source_key = ?1"),
                [&key],
                read_request,
            ).optional()?;
            if let Some(existing) = existing {
                if !existing.incoming.same_principal(incoming) {
                    return Err(StoreError::Invalid("request identity changed on redelivery".into()));
                }
                return Ok(existing);
            }
            let id = crate::new_ulid();
            tx.execute(
                "INSERT INTO bot_requests (id, source_key, chat_id, message_id, incoming, channel, received_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![id, key, incoming.chat_id, incoming.message_id, json(incoming)?,
            matches!(&incoming.origin, Origin::Feishu(_)), Utc::now().timestamp()],
            )?;
            let request = load_by_id(&tx, &id)?;
            tx.commit()?;
            Ok(request)
        })
    }

    pub fn request_for_message(&self, chat_id: &str, message_id: &str) -> Result<Option<Request>> {
        self.with(|conn| {
            Ok(conn.query_row(
                &format!("SELECT {REQUEST_COLUMNS} FROM bot_requests WHERE chat_id = ?1 AND message_id = ?2"),
                params![chat_id, message_id],
                read_request,
            ).optional()?)
        })
    }

    pub fn request_for_source(&self, incoming: &Incoming) -> Result<Option<Request>> {
        self.with(|conn| {
            let request = conn.query_row(
                &format!("SELECT {REQUEST_COLUMNS} FROM bot_requests WHERE source_key = ?1"),
                [incoming.source_key()],
                read_request,
            ).optional()?;
            if request.as_ref().is_some_and(|request| !request.incoming.same_principal(incoming)) {
                return Err(StoreError::Invalid("request identity changed on redelivery".into()));
            }
            Ok(request)
        })
    }

    pub fn request_by_source_key(&self, source_key: &str) -> Result<Option<Request>> {
        self.with(|conn| {
            Ok(conn.query_row(
                &format!("SELECT {REQUEST_COLUMNS} FROM bot_requests WHERE source_key = ?1"),
                [source_key],
                read_request,
            ).optional()?)
        })
    }

    pub fn pending_channel_requests(&self) -> Result<Vec<Request>> {
        self.with(|conn| {
            let mut statement = conn.prepare(&format!(
                "SELECT {REQUEST_COLUMNS} FROM bot_requests
                 WHERE channel = 1 AND handed_off = 0 AND error IS NULL ORDER BY received_at, id",
            ))?;
            let rows = statement.query_map([], read_request)?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// Desktop messages whose intake is on disk but whose hand-off to the
    /// queue was not acknowledged before the engine exited.
    pub fn pending_desktop_requests(&self) -> Result<Vec<Request>> {
        self.with(|conn| {
            let mut statement = conn.prepare(&format!(
                "SELECT {REQUEST_COLUMNS} FROM bot_requests
                 WHERE channel = 0 AND handed_off = 0 AND error IS NULL ORDER BY received_at, id",
            ))?;
            let rows = statement.query_map([], read_request)?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn finish_request_handoff(&self, id: &str, error: Option<&str>) -> Result<()> {
        self.with(|conn| {
            conn.execute(
                "UPDATE bot_requests SET handed_off = ?2, error = ?3
                 WHERE id = ?1 AND handed_off = 0",
                params![id, error.is_none(), error],
            )?;
            Ok(())
        })
    }

    pub fn request_plan(&self, id: &str) -> Result<Vec<Item>> {
        self.with(|conn| load_items(conn, id))
    }

    pub fn submit_request_plan(&self, id: &str, words: &str, proposals: &[Proposal]) -> Result<Vec<Item>> {
        self.with(|conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let request = load_by_id(&tx, id)?;
            if request.plan_rev != 0 {
                return load_items(&tx, id);
            }
            let projects = request.incoming.projects.as_slice();
            if projects.is_empty()
                || request.incoming.worker.is_some()
                || request.error.is_some()
                || !request.handed_off
                || request.incoming.text_fingerprint != words_fingerprint(words)
            {
                return Err(StoreError::Invalid("request does not authorize planning".into()));
            }
            if proposals.is_empty() || proposals.len() > 16 {
                return Err(StoreError::Invalid("plan requires 1–16 items".into()));
            }
            for (ordinal, proposal) in proposals.iter().enumerate() {
                // The Bot may name a project by alias or spaceId; store the
                // canonical spaceId so materialize validates the same value.
                let Some(project) = resolve_project(projects, &proposal.project) else {
                    return Err(StoreError::Invalid("project is outside the request's scope".into()));
                };
                if proposal.completion_policy == TicketCompletionPolicy::VerifiedPullRequest
                    && (project.checkout != crate::CheckoutMode::Worktree
                        || proposal.acceptance.trim().is_empty())
                {
                    return Err(StoreError::Invalid(format!(
                        "verified pull request item {} needs a worktree project and acceptance",
                        ordinal + 1
                    )));
                }
                if proposal.goal.trim().is_empty() || proposal.scope.trim().is_empty()
                    || proposal.acceptance.trim().is_empty()
                {
                    return Err(StoreError::Invalid(format!("invalid plan item {}", ordinal + 1)));
                }
                let mut stored = proposal.clone();
                stored.project = project.space_id.clone();
                tx.execute(
                    "INSERT INTO bot_request_items (item_id, request_id, ordinal, proposal)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![crate::new_ulid(), id, ordinal as u32, json(&stored)?],
                )?;
            }
            tx.execute("UPDATE bot_requests SET plan_rev = 1 WHERE id = ?1", [id])?;
            let items = load_items(&tx, id)?;
            tx.commit()?;
            Ok(items)
        })
    }

    pub fn materialize_request_item(
        &self, request_id: &str, item_id: &str, original: &str,
    ) -> Result<(Ticket, bool)> {
        self.with(|conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let request = load_by_id(&tx, request_id)?;
            let item = tx.query_row(
                "SELECT item_id, proposal, ticket_id FROM bot_request_items
                 WHERE request_id = ?1 AND item_id = ?2",
                params![request_id, item_id],
                read_item,
            )?;
            if let Some(ticket_id) = &item.ticket_id {
                return Ok((tx.query_row(
                    "SELECT * FROM tickets WHERE id = ?1",
                    [ticket_id],
                    crate::store::read_ticket_row,
                )?, true));
            }
            let project = request.incoming.projects
                .into_iter()
                .find(|project| project.space_id == item.proposal.project)
                .ok_or_else(|| StoreError::Invalid("item project is outside the request's scope".into()))?;
            let new = NewTicket {
                bot_id: request.incoming.bot_id,
                title: item.proposal.goal,
                branch_slug: item.proposal.branch_slug,
                brief: item.proposal.scope,
                done_means: item.proposal.acceptance,
                request: original.to_string(),
                project,
                requester: Some(match request.incoming.origin {
                    Origin::Desktop { device_id, .. } => format!("desktop:{device_id}"),
                    Origin::Feishu(event) => format!("feishu:{}:{}", event.binding_id, event.sender.id),
                }),
                completion_policy: item.proposal.completion_policy,
            };
            let ticket = insert_ticket(&tx, &new)?;
            tx.execute(
                "UPDATE bot_request_items SET ticket_id = ?2 WHERE item_id = ?1",
                params![item_id, ticket.id],
            )?;
            tx.commit()?;
            Ok((ticket, false))
        })
    }

    /// Materialize a plan item and, when the Bot has capacity right now,
    /// claim its dispatch in the same transaction. An item that already has
    /// a ticket returns it as reused without a new claim.
    pub fn materialize_request_item_and_claim(
        &self,
        request_id: &str,
        item_id: &str,
        original: &str,
        owner: &str,
        lease: std::time::Duration,
    ) -> Result<TicketReceipt> {
        self.with(|conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let request = load_by_id(&tx, request_id)?;
            let item = tx.query_row(
                "SELECT item_id, proposal, ticket_id FROM bot_request_items
                 WHERE request_id = ?1 AND item_id = ?2",
                params![request_id, item_id],
                read_item,
            )?;
            if let Some(ticket_id) = &item.ticket_id {
                return Ok(TicketReceipt {
                    ticket: tx.query_row(
                        "SELECT * FROM tickets WHERE id = ?1",
                        [ticket_id],
                        crate::store::read_ticket_row,
                    )?,
                    reused: true,
                    lease: None,
                });
            }
            let project = request.incoming.projects
                .into_iter()
                .find(|project| project.space_id == item.proposal.project)
                .ok_or_else(|| StoreError::Invalid("item project is outside the request's scope".into()))?;
            let new = NewTicket {
                bot_id: request.incoming.bot_id,
                title: item.proposal.goal,
                branch_slug: item.proposal.branch_slug,
                brief: item.proposal.scope,
                done_means: item.proposal.acceptance,
                request: original.to_string(),
                project,
                requester: Some(match request.incoming.origin {
                    Origin::Desktop { device_id, .. } => format!("desktop:{device_id}"),
                    Origin::Feishu(event) => format!("feishu:{}:{}", event.binding_id, event.sender.id),
                }),
                completion_policy: item.proposal.completion_policy,
            };
            let ticket = insert_ticket(&tx, &new)?;
            let event_id = format!("create:{}", ticket.id);
            let claimed =
                claim_queued_in_tx(&tx, &ticket.id, &event_id, owner, lease, false)?;
            let ticket = if claimed.is_some() {
                tx.query_row("SELECT * FROM tickets WHERE id = ?1", [&ticket.id], crate::store::read_ticket_row)?
            } else {
                ticket
            };
            tx.execute(
                "UPDATE bot_request_items SET ticket_id = ?2 WHERE item_id = ?1",
                params![item_id, ticket.id],
            )?;
            tx.commit()?;
            Ok(TicketReceipt {
                ticket,
                reused: false,
                lease: claimed,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(id: &str) -> ProjectBinding {
        ProjectBinding {
            space_id: id.into(),
            alias: id.into(),
            base_branch: "main".into(),
            checkout: Default::default(),
            instructions: String::new(),
        }
    }

    fn desktop(message: &str, text: &str) -> Incoming {
        Incoming {
            bot_id: "bot_1".into(),
            chat_id: "home".into(),
            message_id: message.into(),
            origin: Origin::Desktop { device_id: "device_a".into() },
            text_fingerprint: words_fingerprint(text),
            text: text.into(),
            attachments: vec![],
            projects: vec![project("space_a"), project("space_b")],
            worker: None,
        }
    }

    fn proposal(goal: &str, quote: &str) -> Proposal {
        Proposal {
            goal: goal.into(),
            scope: "scope".into(),
            project: "space_a".into(),
            acceptance: "tests pass".into(),
            source_ref: quote.into(),
            branch_slug: "".into(),
            completion_policy: TicketCompletionPolicy::WorkerReport,
        }
    }

    #[test]
    fn first_plan_creates_three_stable_distinct_items_and_retries_read_them_back() {
        let store = BotStore::open_in_memory().unwrap();
        let request = store.accept_request(&desktop("m1", "修一，修二，修三")).unwrap();
        store.finish_request_handoff(&request.id, None).unwrap();
        let proposed = vec![
            proposal("修一", "修一"),
            proposal("修二", "修二"),
            proposal("修三", "修三"),
        ];
        let first = store.submit_request_plan(&request.id, "修一，修二，修三", &proposed).unwrap();
        assert_eq!(first.len(), 3);
        let ids: std::collections::HashSet<&str> =
            first.iter().map(|item| item.item_id.as_str()).collect();
        assert_eq!(ids.len(), 3);

        // A model retry with different words must not renumber or mutate the plan.
        let second = store
            .submit_request_plan(&request.id, "修一，修二，修三", &[proposal("新说法", "修一")])
            .unwrap();
        assert_eq!(second, first);
    }

    #[test]
    fn duplicate_delivery_returns_the_same_request_and_identity_cannot_change() {
        let store = BotStore::open_in_memory().unwrap();
        let incoming = desktop("m1", "修一");
        let first = store.accept_request(&incoming).unwrap();
        let again = store.accept_request(&incoming).unwrap();
        assert_eq!(first.id, again.id);
        assert_eq!(first.incoming, again.incoming);

        let mut other = incoming.clone();
        other.origin = Origin::Desktop { device_id: "device_b".into() };
        assert!(store.accept_request(&other).is_err());
    }

    #[test]
    fn plan_rejects_unknown_project_and_accepts_alias_or_missing_locator() {
        let store = BotStore::open_in_memory().unwrap();
        let mut incoming = desktop("m2", "单独开一个工单重新好好设计实现下吧");
        incoming.projects[0].alias = "nia".into();
        let request = store.accept_request(&incoming).unwrap();
        store.finish_request_handoff(&request.id, None).unwrap();
        let mut wrong_project = proposal("修一", "修一");
        wrong_project.project = "space_other".into();
        assert!(store.submit_request_plan(&request.id, &incoming.text, &[wrong_project]).is_err());
        assert!(store.request_plan(&request.id).unwrap().is_empty());

        // The Bot may name the project by its board alias, and the locator is
        // optional: a paraphrase or empty sourceRef never blocks the plan.
        let mut by_alias = proposal("重新设计", "");
        by_alias.project = "nia".into();
        let mut paraphrased = proposal("补实现", "上一轮说的设计方案");
        paraphrased.project = "space_a".into();
        let items = store
            .submit_request_plan(&request.id, &incoming.text, &[by_alias, paraphrased])
            .unwrap();
        assert_eq!(items.len(), 2);
        assert!(items.iter().all(|item| item.proposal.project == "space_a"));
        assert_eq!(items[0].proposal.source_ref, "");
        assert_eq!(items[1].proposal.source_ref, "上一轮说的设计方案");
    }

    #[test]
    fn planned_item_and_ticket_materialize_atomically_once_and_survive_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bot.sqlite3");
        let (request_id, item_id, ticket_id) = {
            let store = BotStore::open(&path).unwrap();
            let request = store.accept_request(&desktop("m3", "修一")).unwrap();
            store.finish_request_handoff(&request.id, None).unwrap();
            let items = store.submit_request_plan(&request.id, "修一", &[proposal("修一", "修一")]).unwrap();
            let (ticket, _) = store.materialize_request_item(&request.id, &items[0].item_id, &request.incoming.text).unwrap();
            let origin = store.request_for_ticket(&ticket.id).unwrap().unwrap();
            assert_eq!(origin.id, request.id);
            assert_eq!(origin.incoming, request.incoming);
            let (repeat, reused) = store.materialize_request_item(&request.id, &items[0].item_id, &request.incoming.text).unwrap();
            assert!(reused);
            assert_eq!(ticket.id, repeat.id);
            assert_eq!(store.tickets(&request.incoming.bot_id, None).unwrap().len(), 1);
            (request.id, items[0].item_id.clone(), ticket.id)
        };
        let store = BotStore::open(&path).unwrap();
        let items = store.request_plan(&request_id).unwrap();
        assert_eq!(items[0].item_id, item_id);
        assert_eq!(items[0].ticket_id.as_deref(), Some(ticket_id.as_str()));
        assert_eq!(store.ticket(&ticket_id).unwrap().unwrap().request, "修一");
    }

    #[test]
    fn accepted_but_unhanded_request_is_recoverable_and_worker_cannot_be_planned() {
        let store = BotStore::open_in_memory().unwrap();
        let incoming = desktop("m4", "改一下");
        let request = store.accept_request(&incoming).unwrap();
        assert!(!request.handed_off);
        assert_eq!(store.pending_desktop_requests().unwrap(), vec![request.clone()]);
        assert!(store.pending_channel_requests().unwrap().is_empty());
        assert!(store.submit_request_plan(&request.id, "改一下", &[proposal("改一下", "改一下")]).is_err());

        let worker = Incoming {
            worker: Some(WorkerTarget {
                ticket_id: "NIA-1".into(), attempt: 1, result_revision: 0,
                goal_revision: 0, control_revision: 0,
            }),
            projects: vec![],
            ..incoming.clone()
        };
        assert!(store.accept_request(&worker).is_err(), "same source key cannot switch identity");

        let mut fresh = incoming.clone();
        fresh.message_id = "m5".into();
        fresh.worker = Some(WorkerTarget {
            ticket_id: "NIA-1".into(), attempt: 1, result_revision: 0,
            goal_revision: 0, control_revision: 0,
        });
        fresh.projects = vec![];
        let worker_request = store.accept_request(&fresh).unwrap();
        store.finish_request_handoff(&worker_request.id, None).unwrap();
        assert!(store.submit_request_plan(&worker_request.id, "改一下", &[proposal("改一下", "改一下")]).is_err());
    }

    #[test]
    fn verified_pull_request_plan_requires_worktree_and_acceptance() {
        let store = BotStore::open_in_memory().unwrap();
        let mut incoming = desktop("m6", "开个 PR");
        incoming.projects[0].checkout = crate::CheckoutMode::Shared;
        let request = store.accept_request(&incoming).unwrap();
        store.finish_request_handoff(&request.id, None).unwrap();
        let mut item = proposal("开 PR", "开个 PR");
        item.completion_policy = TicketCompletionPolicy::VerifiedPullRequest;
        assert!(store.submit_request_plan(&request.id, "开个 PR", &[item]).is_err());
    }
}
