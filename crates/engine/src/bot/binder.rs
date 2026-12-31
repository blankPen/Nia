//! The resident session binder: keeps each open ticket's state in sync with
//! its worker session's live facts.
//!
//! The ledger owns lifecycle decisions. [`sync`] projects worker facts and
//! persists them against the snapshot it read; a read-only view must not
//! present an uncommitted lifecycle change as a decision.
//!
//! Binding is decoupled from dispatch leases: as long as a ticket is open and
//! has a `worker_chat_id`, the watcher/binder keeps observing the chat's
//! journal and session status. Writes to the journal (a direct user message,
//! stop, answer or restart) move the ticket without going through the
//! scheduler.

use chrono::{DateTime, Utc};
use nia_bot::projection::{project, projection_of, SessionFact};
use nia_proto::bot::{
    ControlStage, Need, NeedKind, NeedSource, Ticket, TicketEvidenceView, TicketOutcomeView,
    TicketView,
};
use nia_proto::{ChatIndicator, SessionStatus, UserInputQuestion};

use crate::bot::BotDeps;

/// Read the live facts of a worker chat from `Sessions` and the workspace.
///
/// `pending` carries the concrete session gate the watcher saw in the journal
/// (question text, approval id); after a restart the ticket's own `Need`
/// (when owned by the session) supplies the kind.
pub fn session_fact(
    deps: &BotDeps,
    ticket: &Ticket,
    chat_id: &str,
    pending: Option<&Need>,
    user_stopped: bool,
    last_error: Option<String>,
) -> SessionFact {
    let present = deps.workspace.chat(chat_id).ok().flatten().is_some();
    let session = deps.sessions.session_status(chat_id);
    let status = session.as_ref().map(|session| session.status);
    let turn_in_flight = deps.sessions.turn_in_flight(chat_id);
    let background_work = deps.sessions.holds_background_work(chat_id);
    let waiting_background = deps.sessions.waiting_on_background(chat_id);
    let queued_input = deps.sessions.queued_input(chat_id);
    let indicator = match status {
        Some(SessionStatus::Working) => Some(ChatIndicator::Working),
        Some(SessionStatus::AwaitingInput) => Some(ChatIndicator::AwaitingInput),
        Some(SessionStatus::Errored) => Some(ChatIndicator::Errored),
        Some(SessionStatus::Idle) if background_work || waiting_background => {
            Some(ChatIndicator::Waiting)
        }
        Some(SessionStatus::Idle) => Some(ChatIndicator::Idle),
        None => None,
    };
    let pending_kind = pending
        .map(|need| need.kind)
        .or_else(|| {
            ticket
                .need
                .as_ref()
                .filter(|need| need.source == nia_proto::bot::NeedSource::Session)
                .map(|need| need.kind)
        });
    let awaiting = status == Some(SessionStatus::AwaitingInput);
    let approval_pending = awaiting && pending_kind == Some(NeedKind::Approval);
    let input_pending = awaiting && !approval_pending;
    let snapshot = deps.bot.store().worker_snapshot(&ticket.id).ok().flatten();
    let last_activity_at = snapshot
        .as_ref()
        .and_then(|snapshot| snapshot.last_activity_at)
        .or_else(|| session.as_ref().map(|session| session.updated_at));
    let current_step = snapshot
        .as_ref()
        .and_then(|snapshot| snapshot.summary.as_deref())
        .and_then(|summary| {
            summary
                .lines()
                .rev()
                .map(str::trim)
                .find(|line| !line.is_empty())
        })
        .map(|line| line.chars().take(80).collect());
    let _ = deps.sessions.user_stop_count(chat_id);
    SessionFact {
        chat_id: chat_id.to_string(),
        present,
        status,
        indicator,
        turn_in_flight,
        background_work,
        waiting_background,
        queued_input,
        input_pending,
        approval_pending,
        user_stopped,
        last_error,
        last_activity_at,
        current_step,
    }
}

/// Whether this ticket's worker session is executing right now according to
/// `Sessions` (not just a lease). The scheduler uses this to avoid starting a
/// second worker over a chat that is still working, awaiting or holding
/// background work.
pub fn worker_is_active(deps: &BotDeps, ticket: &Ticket) -> bool {
    let Some(chat_id) = ticket
        .worker_chat_id
        .as_deref()
        .map(str::trim)
        .filter(|chat_id| !chat_id.is_empty())
    else {
        return false;
    };
    worker_chat_is_active(deps, chat_id)
}

/// Whether the session behind `chat_id` still has work in flight.
///
/// The same liveness test as [`worker_is_active`], for callers that only
/// have the chat id (lease recovery holding a `DispatchLease`).
pub fn worker_chat_is_active(deps: &BotDeps, chat_id: &str) -> bool {
    deps.sessions.turn_in_flight(chat_id)
        || deps.sessions.session_status(chat_id).is_some_and(|session| {
            matches!(
                session.status,
                SessionStatus::Working | SessionStatus::AwaitingInput
            )
        })
        || deps.sessions.holds_background_work(chat_id)
        || deps.sessions.waiting_on_background(chat_id)
        || deps.sessions.queued_input(chat_id)
}

fn live_input_need(question: &UserInputQuestion) -> Need {
    let note = if !question.header.trim().is_empty() {
        question.header.clone()
    } else if !question.question.trim().is_empty() {
        question.question.chars().take(200).collect()
    } else {
        "worker 在等你回答".to_string()
    };
    Need {
        kind: NeedKind::Input,
        source: NeedSource::Session,
        note,
        question: Some(question.question.clone()),
        options: question.options.clone(),
        responsible: "owner".into(),
        wake_condition: "收到回答后恢复 worker".into(),
        expires_at: None,
    }
}

/// Overlay the concrete live question onto the control plane before
/// projecting, so a state change seen before the journal replay still shows
/// the question text and options instead of a generic placeholder.
fn with_live_session_need(deps: &BotDeps, ticket: &Ticket, fact: &SessionFact) -> Ticket {
    let mut effective = ticket.clone();
    if fact.input_pending
        && !fact.approval_pending
        && let Some(questions) = deps.sessions.pending_input_questions(&fact.chat_id)
        && let Some(question) = questions.first()
    {
        effective.need = Some(live_input_need(question));
    }
    effective
}

/// The live view for one stored ticket, without writing anything.
pub fn ticket_view(deps: &BotDeps, ticket: &Ticket) -> TicketView {
    let store = deps.bot.store();
    let delivery = store.delivery_record(&ticket.id).ok().flatten();
    let chat_id = ticket
        .worker_chat_id
        .as_deref()
        .map(str::trim)
        .filter(|chat_id| !chat_id.is_empty());
    let mut view = match chat_id {
        Some(chat_id) if !ticket.status.is_closed() && ticket.control_stage != ControlStage::Closed => {
            let fact = session_fact(deps, ticket, chat_id, None, ticket.paused, None);
            let effective = with_live_session_need(deps, ticket, &fact);
            project(&effective, Some(&fact), delivery.as_ref())
        }
        _ => project(ticket, None, delivery.as_ref()),
    };
    let awaiting_binding = chat_id.is_none()
        && store.live_dispatch(&ticket.id).ok().flatten().is_some_and(|lease| {
            lease.state == nia_bot::DISPATCH_CLAIMED
        });
    if (view.status.is_closed() && !ticket.status.is_closed())
        || awaiting_binding
        || (super::verified::enabled(ticket) && (ticket.paused || ticket.archived))
    {
        view.status = ticket.status;
        view.control_stage = ticket.control_stage;
        view.need = ticket.need.clone();
        view.review_pending = ticket.review_pending;
        view.ticket = ticket.clone();
    }
    if super::verified::enabled(ticket) {
        view.outcome = Some(outcome_view(deps, ticket, &view));
    }
    view
}

/// A display-only reading of the verified-delivery pilot. The outcome is
/// derived from the same projected view, never stored as a writable field.
fn outcome_view(deps: &BotDeps, ticket: &Ticket, view: &TicketView) -> TicketOutcomeView {
    let (kind, label, next_step) = if ticket.paused && !view.status.is_closed() {
        ("paused", "已暂停", "自动动作已暂停；核对后可继续或取消。")
    } else {
        match view.status {
            nia_proto::bot::TicketStatus::Done if ticket.result.as_ref().is_some_and(|result| result.manual_confirmation) => {
                ("manually-accepted", "人工确认完成", "你接受了当前结果；这不代表 CI 已通过或 PR 已合并。")
            }
            nia_proto::bot::TicketStatus::Done if ticket.result.as_ref().is_some_and(|result| result.merged) => {
                ("verified", "已核验并合并", "当前证据满足约定；PR 已自动合并。")
            }
            nia_proto::bot::TicketStatus::Done => {
                ("verified", "已核验", "当前证据满足约定；未自动合并。")
            }
            nia_proto::bot::TicketStatus::Cancelled => {
                ("cancelled", "已取消", "此目标不再推进。")
            }
            nia_proto::bot::TicketStatus::Running => {
                ("in-progress", "进行中", "正在执行；有实质变化后再核验。")
            }
            nia_proto::bot::TicketStatus::Todo => {
                ("in-progress", "排队中", "等待执行。")
            }
            nia_proto::bot::TicketStatus::Waiting => match view.need.as_ref() {
                Some(need) if need.kind == NeedKind::External => {
                    ("waiting-external", "等外部", "等待外部证据；无需你操作。")
                }
                Some(need) if need.source == NeedSource::Delivery => {
                    ("needs-decision", "需要你决定", "核对当前证据与建议后决定继续还是停止。")
                }
                Some(_) => ("needs-decision", "需要你决定", "请打开工单回答或处理。"),
                None => ("unknown", "状态待核验", "还没有足够的当前证据。"),
            },
        }
    };
    let (source, observed, summary, current_version) = deps.bot.store().events(&ticket.id).ok()
        .and_then(|events| events.into_iter().rev().find(|event| {
            event.data["verifiedRevision"].is_object()
        }).and_then(|event| {
            let proof = &event.data["verifiedRevision"];
            let checked = proof.get("checkedAt").and_then(|value| {
                value.as_str().and_then(|text| DateTime::parse_from_rfc3339(text).ok())
                    .map(|at| at.with_timezone(&Utc))
                    .or_else(|| value.as_i64().and_then(|secs| DateTime::from_timestamp(secs, 0)))
            });
            let provider = proof.get("provider").and_then(|value| value.as_str())
                .unwrap_or("github").to_owned();
            let head = proof.get("head").and_then(|value| value.as_str()).unwrap_or_default();
            let base = proof.get("base").and_then(|value| value.as_str()).unwrap_or_default();
            let current_version = proof["goalRevision"].as_u64().is_none_or(|revision| revision == ticket.goal_revision)
                && proof["controlRevision"].as_u64().is_none_or(|revision| revision.saturating_add(1) == ticket.control_revision)
                && proof["resultRevision"].as_u64().is_none_or(|revision| revision.saturating_add(1) == ticket.result_revision);
            Some((provider, checked, format!("提交 {} → 基线 {}", short_sha(head), short_sha(base)), current_version))
        }))
        .unwrap_or_else(|| ("未记录".to_owned(), None, "还没有当前提交的核验记录".to_owned(), false));
    let fresh = kind == "verified" && observed.is_some() && current_version;
    let evidence = Some(TicketEvidenceView {
        source,
        freshness: if fresh { "fresh" } else if observed.is_some() { "stale" } else { "unknown" }.into(),
        observed_at: observed,
        summary: Some(summary),
    });
    TicketOutcomeView {
        kind: kind.into(),
        label: label.into(),
        next_step: Some(next_step.into()),
        evidence,
    }
}

fn short_sha(sha: &str) -> String {
    sha.chars().take(8).collect()
}

/// What one applied projection did.
#[derive(Debug, Clone)]
pub struct Applied {
    pub previous: Ticket,
    pub ticket: Ticket,
    pub view: TicketView,
}

/// Project and persist the ticket's derived state, then report transitions.
///
/// `fact` overrides the live session facts when the caller has fresher
/// journal-derived details (a concrete question, a just-observed user stop).
/// A closed ticket is frozen except for advancing its journal cursor.
pub fn sync(
    deps: &BotDeps,
    ticket_id: &str,
    fact: Option<&SessionFact>,
    last_seq: Option<u64>,
    actor: &str,
    trigger: &str,
) -> Option<Applied> {
    let store = deps.bot.store();
    let previous = store.ticket(ticket_id).ok().flatten()?;
    let closed = previous.status.is_closed() || previous.control_stage == ControlStage::Closed;
    if closed {
        if let (Some(seq), Some(fact)) = (last_seq, fact) {
            let _ = store.advance_worker_cursor(ticket_id, &fact.chat_id, seq);
        }
        return None;
    }
    let chat_id = previous
        .worker_chat_id
        .as_deref()
        .map(str::trim)
        .filter(|chat_id| !chat_id.is_empty())
        .map(str::to_owned);
    let owned_fact;
    let fact_ref = match fact {
        Some(fact) => fact,
        None => {
            let Some(chat_id) = chat_id.as_deref() else {
                return None;
            };
            owned_fact = session_fact(deps, &previous, chat_id, None, previous.paused, None);
            &owned_fact
        }
    };
    let delivery = store.delivery_record(ticket_id).ok().flatten();
    let effective = with_live_session_need(deps, &previous, fact_ref);
    let view = project(&effective, Some(fact_ref), delivery.as_ref());
    if fact_ref.chat_id != chat_id.as_deref().unwrap_or_default() {
        return None;
    }
    match store.apply_current_projection(
        &previous,
        &projection_of(&view),
        last_seq,
        actor,
        trigger,
    ) {
        Ok(ticket) => {
            refresh_snapshot(deps, &ticket, fact_ref, &view);
            deps.bot.notify();
            crate::bot::reporter::report_transition(deps, &previous, &ticket, &view, last_seq);
            Some(Applied {
                previous,
                ticket,
                view,
            })
        }
        Err(error) => {
            tracing::warn!(target: "nia::bot", %ticket_id, %error, "binder: projection not applied");
            None
        }
    }
}

/// Re-project a ticket from the live session row and report any change.
pub fn sync_live(deps: &BotDeps, ticket_id: &str, actor: &str, trigger: &str) -> Option<Applied> {
    sync(deps, ticket_id, None, None, actor, trigger)
}

/// Keep the materialized worker snapshot's live status in step with the real
/// session (the board and legacy clients read it).
pub fn refresh_snapshot(deps: &BotDeps, ticket: &Ticket, fact: &SessionFact, view: &TicketView) {
    let store = deps.bot.store();
    let mut snapshot = store
        .worker_snapshot(&ticket.id)
        .ok()
        .flatten()
        .unwrap_or_default();
    snapshot.ticket_id = ticket.id.clone();
    snapshot.worker_chat_id = fact.chat_id.clone();
    snapshot.session_status = fact.status_label().to_string();
    snapshot.last_activity_at = fact.last_activity_at.or(snapshot.last_activity_at);
    snapshot.waiting = ticket.need.clone();
    snapshot.review_pending = view.review_pending;
    snapshot.result = ticket.result.clone();
    snapshot.pull_request = ticket
        .result
        .as_ref()
        .and_then(|result| result.pull_request.clone());
    let _ = store.upsert_worker_snapshot(&snapshot);
}

/// The current time for callers recording activity.
pub fn now() -> DateTime<Utc> {
    Utc::now()
}
