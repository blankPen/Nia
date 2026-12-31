//! Pure ticket projection: the one place a ticket's derived status is decided.
//!
//! A ticket's persistent row keeps only intent and gates — whether it is
//! queued, open or closed, what it waits for, and the evidence left by its
//! worker. The five-way [`TicketStatus`] shown to people, the Bot and the
//! board is computed here from that control plane plus the live worker
//! session facts. Every caller (binder, reconcile, RPC, board) uses the same
//! function, so no two paths can disagree about what a ticket is doing.

use chrono::{DateTime, Utc};
use nia_proto::bot::{
    ControlStage, Need, NeedKind, NeedSource, Ticket, TicketCompletionPolicy, TicketStatus,
    TicketView, WorkerView,
};
use nia_proto::{ChatIndicator, SessionStatus};

use crate::delivery::{DeliveryRecord, before_delivery};
use crate::state::MAX_ATTEMPTS;

/// Live facts about the worker session bound to a ticket. Derived from
/// `Sessions` (status, in-flight turn, background work) and the worker's
/// journal (pending question/approval), never from the ticket row itself.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionFact {
    pub chat_id: String,
    /// Whether the worker chat still exists in the workspace.
    pub present: bool,
    pub status: Option<SessionStatus>,
    pub indicator: Option<ChatIndicator>,
    pub turn_in_flight: bool,
    pub background_work: bool,
    /// Parked waiting on background work that will wake the agent.
    pub waiting_background: bool,
    /// A queued user input is waiting to be taken by the session.
    pub queued_input: bool,
    /// The worker asked a question that has not been answered.
    pub input_pending: bool,
    /// The worker is blocked on a permission/approval.
    pub approval_pending: bool,
    /// The person explicitly stopped this worker (not an engine nudge).
    pub user_stopped: bool,
    /// The last turn ended in an error.
    pub last_error: Option<String>,
    pub last_activity_at: Option<DateTime<Utc>>,
    pub current_step: Option<String>,
}

impl SessionFact {
    /// A minimal fact for a chat with no live row: present is still true if the
    /// workspace knows the chat, but no turn is running.
    pub fn idle(chat_id: impl Into<String>) -> Self {
        SessionFact {
            chat_id: chat_id.into(),
            present: true,
            status: Some(SessionStatus::Idle),
            indicator: Some(ChatIndicator::Idle),
            ..Default::default()
        }
    }

    pub fn working(&self) -> bool {
        self.turn_in_flight
            || self.status == Some(SessionStatus::Working)
            || self.queued_input
            || self.background_work
            || self.waiting_background
    }

    pub fn awaiting_input(&self) -> bool {
        self.input_pending || self.status == Some(SessionStatus::AwaitingInput)
    }

    pub fn errored(&self) -> bool {
        self.status == Some(SessionStatus::Errored) || self.last_error.is_some()
    }

    fn worker_view(&self) -> WorkerView {
        WorkerView {
            chat_id: self.chat_id.clone(),
            present: self.present,
            session_status: self.status,
            indicator: self.indicator,
            turn_in_flight: self.turn_in_flight,
            background_work: self.background_work || self.waiting_background,
            queued_input: self.queued_input,
            last_activity_at: self.last_activity_at,
            current_step: self.current_step.clone(),
        }
    }
}

/// What persisting one projection writes. The status column is only a cache of
/// this; `control_stage`, `need` and `paused` are the durable control plane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TicketProjection {
    pub status: TicketStatus,
    pub control_stage: ControlStage,
    pub need: Option<Need>,
    pub paused: bool,
    pub review_pending: bool,
}

/// Live worker-session status label used by snapshots and the task board.
impl SessionFact {
    pub fn status_label(&self) -> &'static str {
        if self.approval_pending || self.input_pending || self.status == Some(SessionStatus::AwaitingInput) {
            "waiting"
        } else if self.working() {
            "working"
        } else if self.errored() {
            "errored"
        } else {
            "idle"
        }
    }
}

/// The persistent half of a projected view: what `apply_projection` writes.
pub fn projection_of(view: &TicketView) -> TicketProjection {
    TicketProjection {
        status: view.status,
        control_stage: view.control_stage,
        need: view.need.clone(),
        paused: view.ticket.paused,
        review_pending: view.review_pending,
    }
}

/// Whether the worker's evidence satisfies the ticket's completion policy.
///
/// `HumanReview` never completes automatically: a person closes it. Delivery
/// observations on the ticket result and in the delivery record are combined.
pub fn completion_met(
    ticket: &Ticket,
    delivery: Option<&DeliveryRecord>,
) -> bool {
    let Some(result) = ticket.result.as_ref().filter(|result| !result.is_empty()) else {
        return false;
    };
    let merged = result.merged || delivery.is_some_and(|record| record.merged);
    let ci_passed = result.ci_passed || delivery.is_some_and(|record| record.ci_passed);
    let has_pr = result.pull_request.is_some()
        || delivery.is_some_and(|record| record.pull_request.is_some());
    // A PR-bearing result goes through the delivery evidence gate before any
    // policy may close on it (summary, changed files, worktree checks, PR).
    let in_delivery = has_pr
        || matches!(
            ticket.completion_policy,
            TicketCompletionPolicy::PullRequestCreated
                | TicketCompletionPolicy::VerifiedPullRequest
                | TicketCompletionPolicy::PullRequestMerged
        );
    if in_delivery && before_delivery(ticket, result).is_err() {
        return false;
    }
    match ticket.completion_policy {
        // A worker that opened a PR is in a delivery workflow: leave it open
        // for the review/merge gate instead of closing on its text alone.
        TicketCompletionPolicy::WorkerReport => !has_pr,
        TicketCompletionPolicy::CommandPass => !result.checks.is_empty(),
        TicketCompletionPolicy::HumanReview => false,
        // The policy asks for a PR, not a merge: once one exists the gate is met.
        TicketCompletionPolicy::PullRequestCreated => has_pr,
        TicketCompletionPolicy::VerifiedPullRequest => false,
        TicketCompletionPolicy::PullRequestMerged => has_pr && merged && ci_passed,
    }
}

fn with_source(mut need: Need, source: NeedSource) -> Need {
    need.source = source;
    need
}

fn session_need(ticket: &Ticket, kind: NeedKind, fallback_note: &str) -> Need {
    match ticket.need.as_ref() {
        Some(existing)
            if existing.kind == kind && existing.source == NeedSource::Session =>
        {
            let mut need = existing.clone();
            if need.note.trim().is_empty() {
                need.note = fallback_note.to_string();
            }
            need
        }
        _ => Need {
            kind,
            source: NeedSource::Session,
            note: fallback_note.to_string(),
            question: None,
            options: Vec::new(),
            responsible: "owner".into(),
            wake_condition: "收到回答或批准后恢复 worker".into(),
            expires_at: None,
        },
    }
}

/// The delivery gate a completed/idle worker leaves for a person or an
/// external system when the completion policy is not satisfied yet.
fn delivery_need(ticket: &Ticket, delivery: Option<&DeliveryRecord>) -> Need {
    let result = ticket.result.as_ref();
    let has_pr = result.is_some_and(|r| r.pull_request.is_some())
        || delivery.is_some_and(|record| record.pull_request.is_some());
    let (kind, note) = match ticket.completion_policy {
        TicketCompletionPolicy::WorkerReport => {
            if result.is_some_and(|r| !r.is_empty()) {
                match delivery {
                    Some(record) if record.pull_request.is_some() && !record.merged => {
                        (NeedKind::Review, "worker 已完成，等待审核或合并".to_string())
                    }
                    _ => (NeedKind::Review, "worker 已结束，等待确认结果".to_string()),
                }
            } else {
                (NeedKind::Review, "worker 已结束，但没有留下结果".to_string())
            }
        }
        TicketCompletionPolicy::CommandPass => {
            if result.is_some_and(|r| !r.checks.is_empty()) {
                (NeedKind::Review, "检查已通过，等待确认结果".to_string())
            } else {
                (NeedKind::Review, "worker 已完成，但缺少通过的检查记录".to_string())
            }
        }
        TicketCompletionPolicy::HumanReview => {
            (NeedKind::Review, "worker 已完成，等待你审核".to_string())
        }
        TicketCompletionPolicy::PullRequestCreated => {
            if has_pr {
                (NeedKind::Review, "PR 已创建，等待审核".to_string())
            } else {
                (NeedKind::Review, "worker 已结束，但还没有 PR".to_string())
            }
        }
        TicketCompletionPolicy::VerifiedPullRequest => {
            if has_pr {
                (NeedKind::External, "正在核对 PR、冲突和当前提交的 CI".to_string())
            } else {
                (NeedKind::Review, "worker 已结束，但没有可核验的 PR".to_string())
            }
        }
        TicketCompletionPolicy::PullRequestMerged => {
            let merged = result.is_some_and(|r| r.merged)
                || delivery.is_some_and(|record| record.merged);
            if has_pr && merged {
                let ci = result.is_some_and(|r| r.ci_passed)
                    || delivery.is_some_and(|record| record.ci_passed);
                if ci {
                    (NeedKind::Review, "PR 已合并，等待确认结果".to_string())
                } else {
                    (NeedKind::External, "PR 已合并，但 CI 还没有通过".to_string())
                }
            } else if has_pr {
                (NeedKind::External, "PR 已创建，等待合并和 CI".to_string())
            } else {
                (NeedKind::Review, "worker 已结束，但还没有 PR".to_string())
            }
        }
    };
    // Keep an existing delivery note when the gate has not changed kind, so
    // repeated projections do not churn updated_at or re-notify.
    if let Some(existing) = ticket.need.as_ref()
        && existing.source == NeedSource::Delivery
        && (existing.kind == kind
            || ticket.completion_policy == TicketCompletionPolicy::VerifiedPullRequest)
        && !existing.note.trim().is_empty()
    {
        return existing.clone();
    }
    Need {
        kind,
        source: NeedSource::Delivery,
        note,
        question: None,
        options: Vec::new(),
        responsible: "owner".into(),
        wake_condition: "review decision, PR observation or supervisor patrol".into(),
        expires_at: None,
    }
}

fn policy_wait(ticket: &Ticket, need: Need) -> TicketView {
    let mut ticket = ticket.clone();
    ticket.status = TicketStatus::Waiting;
    ticket.control_stage = ControlStage::Open;
    ticket.need = Some(need.clone());
    ticket.review_pending = false;
    TicketView {
        status: TicketStatus::Waiting,
        control_stage: ControlStage::Open,
        need: Some(need),
        review_pending: false,
        worker: None,
        result_revision: ticket.result_revision,
        ticket,
        outcome: None,
    }
}

/// Derive the ticket view from the ticket's control plane, its bound live
/// session fact and delivery observations.
///
/// The precedence is fixed and total:
///
/// 1. `closed` is frozen: later session activity never reopens it.
/// 2. `queued` is `todo`: an old worker chat does not belong to the ticket.
///    An open `running` ticket whose worker chat has not been attached yet
///    (a fresh claim) stays `running`; other open tickets missing a worker
///    still fall back to `todo`.
/// 3. An open ticket whose worker asks a question or waits for approval is
///    `waiting` with a session-owned gate.
/// 4. A worker that is working (or holds background work, or has queued
///    input) is `running`; a previous review gate becomes `review_pending`.
/// 5. A worker that errored retries while attempts remain, otherwise waits
///    for a person; a user stop always waits for the person.
/// 6. An idle worker completes when its evidence satisfies the completion
///    policy, otherwise waits on the delivery gate.
pub fn project(
    ticket: &Ticket,
    session: Option<&SessionFact>,
    delivery: Option<&DeliveryRecord>,
) -> TicketView {
    let worker = ticket
        .worker_chat_id
        .as_deref()
        .filter(|chat_id| !chat_id.trim().is_empty())
        .map(|chat_id| match session {
            Some(fact) => fact.worker_view(),
            None => WorkerView {
                chat_id: chat_id.to_string(),
                present: false,
                session_status: None,
                indicator: None,
                turn_in_flight: false,
                background_work: false,
                queued_input: false,
                last_activity_at: None,
                current_step: None,
            },
        });

    // 1. Closed is frozen.
    if ticket.status.is_closed() || ticket.control_stage == ControlStage::Closed {
        let status = if ticket.status == TicketStatus::Cancelled {
            TicketStatus::Cancelled
        } else {
            TicketStatus::Done
        };
        let mut frozen = ticket.clone();
        frozen.status = status;
        frozen.control_stage = ControlStage::Closed;
        return TicketView {
            status,
            control_stage: ControlStage::Closed,
            need: ticket.need.clone(),
            review_pending: false,
            worker,
            result_revision: ticket.result_revision,
            ticket: frozen,
            outcome: None,
        };
    }

    // 2. Queued is todo.
    if ticket.control_stage == ControlStage::Queued {
        let mut queued = ticket.clone();
        queued.status = TicketStatus::Todo;
        queued.control_stage = ControlStage::Queued;
        queued.need = None;
        queued.paused = false;
        queued.review_pending = false;
        return TicketView {
            status: TicketStatus::Todo,
            control_stage: ControlStage::Queued,
            need: None,
            review_pending: false,
            worker,
            result_revision: ticket.result_revision,
            ticket: queued,
            outcome: None,
        };
    }

    // 2b. A newly created ticket is claimed into Running before its worker
    // chat exists. It is already running on the board; only a queued ticket
    // counts as todo without a worker.
    if ticket.worker_chat_id.is_none()
        && ticket.status == TicketStatus::Running
        && ticket.control_stage == ControlStage::Open
    {
        let mut running = ticket.clone();
        running.status = TicketStatus::Running;
        running.control_stage = ControlStage::Open;
        running.need = None;
        running.paused = false;
        running.review_pending = false;
        return TicketView {
            status: TicketStatus::Running,
            control_stage: ControlStage::Open,
            need: None,
            review_pending: false,
            worker: None,
            result_revision: ticket.result_revision,
            ticket: running,
            outcome: None,
        };
    }

    let prev_review = ticket.review_pending
        || ticket
        .need
        .as_ref()
        .is_some_and(|need| need.kind == NeedKind::Review)
        || delivery.is_some_and(|record| record.review_pending);

    // 3/4/5/6: open.
    let Some(fact) = session else {
        if ticket.status == TicketStatus::Waiting
            && let Some(need) = ticket.need.as_ref()
        {
            return policy_wait(ticket, need.clone());
        }
        // Rule 6: a session we cannot see is not "running".
        let need = Need {
            kind: NeedKind::Unblock,
            source: NeedSource::Policy,
            note: "worker 会话已丢失或不存在，等待恢复或重试".into(),
            question: None,
            options: Vec::new(),
            responsible: "owner".into(),
            wake_condition: "owner retry or supervisor recovery".into(),
            expires_at: None,
        };
        let mut view = policy_wait(ticket, need);
        view.worker = worker;
        return view;
    };
    if !fact.present {
        let need = Need {
            kind: NeedKind::Unblock,
            source: NeedSource::Policy,
            note: "worker 会话已被删除，等待重试或取消".into(),
            question: None,
            options: Vec::new(),
            responsible: "owner".into(),
            wake_condition: "owner retry or cancel".into(),
            expires_at: None,
        };
        let mut view = policy_wait(ticket, need);
        view.worker = worker;
        return view;
    }

    if fact.approval_pending {
        let need = session_need(ticket, NeedKind::Approval, "worker 在等待你批准工具调用");
        let mut view = policy_wait(ticket, need);
        view.worker = worker;
        return view;
    }
    if fact.awaiting_input() {
        let need = session_need(ticket, NeedKind::Input, "worker 在等你回答");
        let mut view = policy_wait(ticket, need);
        view.worker = worker;
        return view;
    }

    // A user stop keeps the ticket waiting until a person explicitly retries
    // or continues the worker; an engine nudge never sets this.
    if fact.user_stopped && !fact.working() {
        let need = Need {
            kind: NeedKind::Unblock,
            source: NeedSource::Policy,
            note: "worker 已被你停止，等待你继续或重试".into(),
            question: None,
            options: Vec::new(),
            responsible: "owner".into(),
            wake_condition: "owner continue or retry".into(),
            expires_at: None,
        };
        let mut view = policy_wait(ticket, need);
        view.ticket.paused = true;
        view.worker = worker;
        return view;
    }

    if fact.working() {
        let mut running = ticket.clone();
        running.status = TicketStatus::Running;
        running.control_stage = ControlStage::Open;
        running.need = None;
        running.paused = false;
        running.review_pending = prev_review;
        return TicketView {
            status: TicketStatus::Running,
            control_stage: ControlStage::Open,
            need: None,
            review_pending: prev_review,
            worker,
            result_revision: ticket.result_revision,
            ticket: running,
            outcome: None,
        };
    }

    if ticket.status == TicketStatus::Waiting
        && let Some(need) = ticket.need.as_ref().filter(|need| {
            need.source == NeedSource::Policy && !need.note.trim().is_empty()
        })
    {
        let mut view = policy_wait(ticket, need.clone());
        view.worker = worker;
        return view;
    }

    // Idle / errored / ended.
    if fact.errored() {
        if ticket.attempt < MAX_ATTEMPTS && !ticket.paused
            && ticket.completion_policy != TicketCompletionPolicy::VerifiedPullRequest
        {
            let mut queued = ticket.clone();
            queued.status = TicketStatus::Todo;
            queued.control_stage = ControlStage::Queued;
            queued.need = None;
            queued.review_pending = false;
            return TicketView {
                status: TicketStatus::Todo,
                control_stage: ControlStage::Queued,
                need: None,
                review_pending: false,
                worker,
                result_revision: ticket.result_revision,
                ticket: queued,
                outcome: None,
            };
        }
        let detail = fact
            .last_error
            .clone()
            .unwrap_or_else(|| "worker 报错结束".into());
        let need = crate::state::unblock_need(ticket.attempt, &detail);
        let mut view = policy_wait(ticket, with_source(need, NeedSource::Policy));
        view.worker = worker;
        return view;
    }

    if completion_met(ticket, delivery) {
        let mut done = ticket.clone();
        done.status = TicketStatus::Done;
        done.control_stage = ControlStage::Closed;
        done.need = None;
        done.review_pending = false;
        return TicketView {
            status: TicketStatus::Done,
            control_stage: ControlStage::Closed,
            need: None,
            review_pending: false,
            worker,
            result_revision: ticket.result_revision,
            ticket: done,
            outcome: None,
        };
    }

    let need = delivery_need(ticket, delivery);
    let mut waiting = policy_wait(ticket, need);
    waiting.worker = worker;
    waiting
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ticket() -> Ticket {
        Ticket {
            id: "NIA-1".into(),
            bot_id: "bot_1".into(),
            number: 1,
            title: "任务".into(),
            branch_slug: String::new(),
            brief: String::new(),
            done_means: "tests pass".into(),
            request: "please".into(),
            status: TicketStatus::Running,
            control_stage: ControlStage::Open,
            last_seq: 0,
            result_revision: 0,
            goal_revision: 0,
            control_revision: 0,
            paused: false,
            review_pending: false,
            need: None,
            project: nia_proto::bot::ProjectBinding {
                space_id: "space".into(),
                alias: "nia".into(),
                base_branch: "main".into(),
                checkout: nia_proto::bot::CheckoutMode::Worktree,
                instructions: String::new(),
            },
            worker_chat_id: Some("worker".into()),
            worktree: None,
            attempt: 1,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            closed_at: None,
            result: None,
            completion_policy: TicketCompletionPolicy::WorkerReport,
            archived: false,
        }
    }

    fn working() -> SessionFact {
        SessionFact {
            chat_id: "worker".into(),
            present: true,
            status: Some(SessionStatus::Working),
            indicator: Some(ChatIndicator::Working),
            turn_in_flight: true,
            ..Default::default()
        }
    }

    fn idle() -> SessionFact {
        SessionFact::idle("worker")
    }

    fn result(summary: &str) -> nia_proto::bot::TicketResult {
        nia_proto::bot::TicketResult {
            summary: summary.into(),
            checks: vec!["cargo test: passed".into()],
            ..Default::default()
        }
    }

    #[test]
    fn closed_tickets_freeze_against_session_activity() {
        let mut closed = ticket();
        closed.status = TicketStatus::Done;
        closed.control_stage = ControlStage::Closed;
        let view = project(&closed, Some(&working()), None);
        assert_eq!(view.status, TicketStatus::Done);
        assert_eq!(view.control_stage, ControlStage::Closed);
        // The live worker is still shown as a read-only fact.
        assert_eq!(view.worker.as_ref().map(|w| w.turn_in_flight), Some(true));

        closed.status = TicketStatus::Cancelled;
        let view = project(&closed, Some(&idle()), None);
        assert_eq!(view.status, TicketStatus::Cancelled);
    }

    #[test]
    fn queued_tickets_are_todo_even_with_an_old_worker_chat() {
        let mut queued = ticket();
        queued.control_stage = ControlStage::Queued;
        queued.status = TicketStatus::Todo;
        let view = project(&queued, Some(&working()), None);
        assert_eq!(view.status, TicketStatus::Todo);
        assert_eq!(view.control_stage, ControlStage::Queued);
        assert!(view.need.is_none());
    }

    #[test]
    fn a_fresh_claim_without_a_worker_stays_running() {
        let mut fresh = ticket();
        fresh.worker_chat_id = None;
        fresh.status = TicketStatus::Running;
        fresh.control_stage = ControlStage::Open;
        let view = project(&fresh, None, None);
        assert_eq!(view.status, TicketStatus::Running);
        assert_eq!(view.control_stage, ControlStage::Open);
        assert!(view.need.is_none());
        assert!(view.worker.is_none());
        // An open ticket missing its worker that is no longer running does
        // not pass for a fresh claim.
        let mut waiting = fresh;
        waiting.status = TicketStatus::Waiting;
        let view = project(&waiting, None, None);
        assert_eq!(view.status, TicketStatus::Waiting);
    }

    #[test]
    fn awaiting_input_and_approval_project_to_waiting_with_a_session_gate() {
        let mut fact = working();
        fact.turn_in_flight = false;
        fact.status = Some(SessionStatus::AwaitingInput);
        fact.input_pending = true;
        let mut t = ticket();
        t.need = Some(Need {
            kind: NeedKind::Input,
            source: NeedSource::Session,
            note: "选哪个方案？".into(),
            question: Some("选哪个方案？".into()),
            options: vec!["A".into(), "B".into()],
            responsible: "owner".into(),
            wake_condition: String::new(),
            expires_at: None,
        });
        let view = project(&t, Some(&fact), None);
        assert_eq!(view.status, TicketStatus::Waiting);
        let need = view.need.expect("need");
        assert_eq!(need.kind, NeedKind::Input);
        assert_eq!(need.source, NeedSource::Session);
        assert_eq!(need.note, "选哪个方案？");
        assert_eq!(need.options.len(), 2);

        t.need = None;
        fact.input_pending = false;
        fact.approval_pending = true;
        let view = project(&t, Some(&fact), None);
        assert_eq!(view.status, TicketStatus::Waiting);
        assert_eq!(view.need.unwrap().kind, NeedKind::Approval);
    }

    #[test]
    fn an_idle_worker_with_an_old_result_does_not_clear_a_policy_wait() {
        let mut waiting = ticket();
        waiting.status = TicketStatus::Waiting;
        waiting.result = Some(result("old turn reported completion"));
        let gate = Need {
            kind: NeedKind::Input,
            source: NeedSource::Policy,
            note: "等人决定是否接受旧结果".into(),
            ..Default::default()
        };
        waiting.need = Some(gate.clone());
        let view = project(&waiting, Some(&idle()), None);
        assert_eq!(view.status, TicketStatus::Waiting);
        assert_eq!(view.need, Some(gate));
    }

    #[test]
    fn working_beats_an_old_review_gate_and_marks_it_pending() {
        let mut t = ticket();
        t.status = TicketStatus::Waiting;
        t.need = Some(Need {
            kind: NeedKind::Review,
            source: NeedSource::Delivery,
            note: "PR 已创建，等待审核".into(),
            ..Default::default()
        });
        let view = project(&t, Some(&working()), None);
        assert_eq!(view.status, TicketStatus::Running);
        assert!(view.need.is_none());
        assert!(view.review_pending);
    }

    #[test]
    fn background_work_and_queued_input_keep_a_ticket_running() {
        let mut fact = idle();
        fact.background_work = true;
        let view = project(&ticket(), Some(&fact), None);
        assert_eq!(view.status, TicketStatus::Running);

        let mut fact = idle();
        fact.queued_input = true;
        let view = project(&ticket(), Some(&fact), None);
        assert_eq!(view.status, TicketStatus::Running);
    }

    #[test]
    fn a_finished_worker_closes_when_the_policy_is_met() {
        let mut t = ticket();
        t.completion_policy = TicketCompletionPolicy::CommandPass;
        t.result = Some(result("做完了"));
        let view = project(&t, Some(&idle()), None);
        assert_eq!(view.status, TicketStatus::Done);
        assert_eq!(view.control_stage, ControlStage::Closed);
        assert!(view.need.is_none());
    }

    #[test]
    fn a_finished_worker_waits_on_the_delivery_gate_when_the_policy_is_not_met() {
        let mut t = ticket();
        t.completion_policy = TicketCompletionPolicy::HumanReview;
        t.result = Some(result("做完了"));
        let view = project(&t, Some(&idle()), None);
        assert_eq!(view.status, TicketStatus::Waiting);
        assert_eq!(view.control_stage, ControlStage::Open);
        let need = view.need.expect("need");
        assert_eq!(need.kind, NeedKind::Review);
        assert_eq!(need.source, NeedSource::Delivery);

        let mut t = ticket();
        t.completion_policy = TicketCompletionPolicy::PullRequestCreated;
        t.result = Some(nia_proto::bot::TicketResult {
            summary: "done".into(),
            changed_files: vec!["src/lib.rs".into()],
            pull_request: Some("https://example/pr/1".into()),
            ..Default::default()
        });
        let view = project(&t, Some(&idle()), None);
        assert_eq!(view.status, TicketStatus::Done);
        assert_eq!(view.control_stage, ControlStage::Closed);

        // A PR under the default worker-report policy stays open for review
        // instead of closing on the worker's text alone.
        let mut t = ticket();
        t.completion_policy = TicketCompletionPolicy::WorkerReport;
        t.result = Some(nia_proto::bot::TicketResult {
            summary: "done".into(),
            changed_files: vec!["src/lib.rs".into()],
            pull_request: Some("https://example/pr/1".into()),
            ..Default::default()
        });
        let view = project(&t, Some(&idle()), None);
        assert_eq!(view.status, TicketStatus::Waiting);
        assert_eq!(view.need.unwrap().kind, NeedKind::Review);

        let mut t = ticket();
        t.completion_policy = TicketCompletionPolicy::PullRequestMerged;
        t.result = Some(nia_proto::bot::TicketResult {
            summary: "done".into(),
            changed_files: vec!["src/lib.rs".into()],
            pull_request: Some("https://example/pr/1".into()),
            ..Default::default()
        });
        let view = project(&t, Some(&idle()), None);
        assert_eq!(view.status, TicketStatus::Waiting);
        assert!(view.need.is_some());
    }

    #[test]
    fn merged_pr_evidence_satisfies_the_merge_policy() {
        let mut t = ticket();
        t.completion_policy = TicketCompletionPolicy::PullRequestMerged;
        t.result = Some(nia_proto::bot::TicketResult {
            summary: "done".into(),
            changed_files: vec!["src/lib.rs".into()],
            pull_request: Some("https://example/pr/1".into()),
            ci_passed: true,
            merged: true,
            ..Default::default()
        });
        let view = project(&t, Some(&idle()), None);
        assert_eq!(view.status, TicketStatus::Done);
        assert_eq!(view.control_stage, ControlStage::Closed);
    }

    #[test]
    fn an_errored_worker_requeues_until_attempts_run_out() {
        let mut fact = idle();
        fact.status = Some(SessionStatus::Errored);
        fact.last_error = Some("build failed".into());
        let mut t = ticket();
        t.attempt = 1;
        let view = project(&t, Some(&fact), None);
        assert_eq!(view.status, TicketStatus::Todo);
        assert_eq!(view.control_stage, ControlStage::Queued);

        t.attempt = MAX_ATTEMPTS;
        let view = project(&t, Some(&fact), None);
        assert_eq!(view.status, TicketStatus::Waiting);
        let need = view.need.expect("need");
        assert_eq!(need.kind, NeedKind::Unblock);
        assert_eq!(need.source, NeedSource::Policy);
        assert!(need.note.contains("build failed"), "{}", need.note);
    }

    #[test]
    fn a_user_stop_waits_for_the_person_and_never_auto_retries() {
        let mut fact = idle();
        fact.user_stopped = true;
        let mut t = ticket();
        t.attempt = 1;
        let view = project(&t, Some(&fact), None);
        assert_eq!(view.status, TicketStatus::Waiting);
        let need = view.need.expect("need");
        assert_eq!(need.kind, NeedKind::Unblock);
        assert_eq!(need.source, NeedSource::Policy);
        assert!(view.ticket.paused);

        // The person continues the worker: it is working again, so running.
        let mut running = working();
        running.user_stopped = false;
        let view = project(&t, Some(&running), None);
        assert_eq!(view.status, TicketStatus::Running);
        assert!(!view.ticket.paused);
    }

    #[test]
    fn a_missing_or_deleted_worker_session_is_never_reported_as_running() {
        let view = project(&ticket(), None, None);
        assert_eq!(view.status, TicketStatus::Waiting);
        assert_eq!(view.status, TicketStatus::Waiting);
        assert_eq!(view.control_stage, ControlStage::Open);
        assert_eq!(view.need.as_ref().unwrap().source, NeedSource::Policy);
        assert_eq!(view.worker.as_ref().map(|w| w.present), Some(false));

        let mut missing = idle();
        missing.present = false;
        let view = project(&ticket(), Some(&missing), None);
        assert_eq!(view.status, TicketStatus::Waiting);
        assert!(!view.worker.unwrap().present);
    }

    #[test]
    fn projection_round_trips_through_the_display_cache() {
        let mut t = ticket();
        t.result = Some(result("done"));
        let view = project(&t, Some(&idle()), None);
        let projection = projection_of(&view);
        assert_eq!(projection.status, TicketStatus::Done);
        assert_eq!(projection.control_stage, ControlStage::Closed);
        assert!(!projection.review_pending);
        assert!(projection.need.is_none());
    }
}
