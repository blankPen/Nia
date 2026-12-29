//! The ticket state machine.
//!
//! Five states, one way each. Everything that moves a ticket goes through
//! [`transition`], so the rules live in one place and can be tested without a
//! database or an engine:
//!
//! ```text
//!   todo ──dispatch──▶ running ──block──▶ waiting
//!    ▲                   │                   │
//!    └─────retry─────────┴───────answer──────┘
//!
//!   running / waiting ──finish──▶ done
//!   any ──cancel──▶ cancelled
//! ```
//!
//! Two rules are worth stating outright:
//!
//! * `done` is the Bot's call. A worker finishing successfully does **not**
//!   close the ticket; it hands the result to the Bot, which decides against
//!   the ticket's `done_means`. The Bot may also reopen a closed ticket
//!   (`done`/`cancelled`) for more work — a finished ticket is not a dead end.
//! * `waiting` is not a dead end either: a ticket waiting on a note, an
//!   answer or a review may still be finished (`Finish` → `done`), resumed
//!   (`Resume` → `running`) or steered with more requirements. The state
//!   machine and the tool/RPC layer agree on this — see
//!   `crates/bot/src/store.rs` and `crates/engine/src/rpc.rs`.
//!   Completion still needs evidence meeting the ticket's `completionPolicy`.
//! * A failure does not end a ticket. It queues it again (`attempt` grows)
//!   until the attempt limit, and then waits for a person.

use nia_proto::bot::{Need, NeedKind, NeedSource, TicketStatus};

/// How many times a ticket may be dispatched before it waits for a person.
pub const MAX_ATTEMPTS: u8 = 3;

/// Something that happened to a ticket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TicketAction {
    /// A worker chat was started for it.
    Dispatch,
    /// It is waiting on something. A waiting ticket always carries the note
    /// saying what for.
    Block(Need),
    /// The thing it waited for arrived; work continues.
    Resume,
    /// The Bot declared it finished.
    Finish,
    /// The run failed (or the Bot wasn't satisfied): queue it again.
    Retry,
    /// A person cancelled it.
    Cancel,
}

/// A transition the state machine refuses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransitionError {
    pub from: TicketStatus,
    pub action: &'static str,
    pub reason: String,
}

impl std::fmt::Display for TransitionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "can't {} a {} ticket: {}",
            self.action, self.from.as_str(), self.reason
        )
    }
}

impl std::error::Error for TransitionError {}

/// Where a ticket goes next.
///
/// A Bot may move a ticket between any two states: a finished
/// (`done`/`cancelled`) ticket can be reopened for more work, a queued ticket
/// can be closed with evidence, and a waiting ticket can be resumed. The
/// invariants that remain live in the store, not here — moving to `waiting`
/// needs a note, moving to `done` needs a result that satisfies the ticket's
/// completion policy.
pub fn transition(
    _current: TicketStatus,
    action: &TicketAction,
) -> Result<TicketStatus, TransitionError> {
    Ok(match action {
        TicketAction::Dispatch | TicketAction::Resume => TicketStatus::Running,
        TicketAction::Block(_) => TicketStatus::Waiting,
        TicketAction::Finish => TicketStatus::Done,
        TicketAction::Retry => TicketStatus::Todo,
        TicketAction::Cancel => TicketStatus::Cancelled,
    })
}

/// Where a failed ticket goes next: back onto the queue, or — once it has
/// used up its attempts — to a person.
pub fn after_failure(attempt: u8) -> TicketStatus {
    if attempt >= MAX_ATTEMPTS {
        TicketStatus::Waiting
    } else {
        TicketStatus::Todo
    }
}

/// The need a ticket carries when its worker is done but the ticket is
/// handed to a person for review instead of closing (an unmerged pull
/// request, a required human acceptance, or another unmet gate).
pub fn review_need(note: impl Into<String>) -> Need {
    Need {
        kind: NeedKind::Review,
        source: NeedSource::Delivery,
        note: note.into(),
        question: None,
        options: Vec::new(),
        responsible: "owner".into(),
        wake_condition: "PR 合并或人工确认后完成".into(),
        expires_at: None,
    }
}

/// The need a ticket carries when its worker reported a pull request that is
/// not merged yet (or is merged but still needs a final check).
pub fn pr_review_need(pull_request: Option<&str>, merged: bool) -> Need {
    let url = pull_request.map(str::trim).filter(|url| !url.is_empty());
    let note = match (url, merged) {
        (Some(url), false) => format!("PR 已创建，等待审核合入：{url}"),
        (Some(url), true) => format!("PR 已合并，等待收尾确认：{url}"),
        (None, _) => "worker 已回报完成，等待人工确认".to_string(),
    };
    review_need(note)
}

/// The need a ticket carries when it runs out of attempts.
///
/// The detail goes into the note as well as the question: the note is what
/// the person's inbox shows, and "it failed" without the reason is not
/// something they can act on.
pub fn unblock_need(attempt: u8, detail: &str) -> Need {
    let detail = detail.trim();
    let short = if detail.chars().count() > 160 {
        let cut: String = detail.chars().take(157).collect();
        format!("{cut}…")
    } else {
        detail.to_string()
    };
    Need {
        kind: NeedKind::Unblock,
        source: NeedSource::Policy,
        note: format!("It failed {attempt} times and needs a decision: {short}"),
        question: Some(detail.to_string()),
        options: Vec::new(),
        responsible: "owner".into(),
        wake_condition: "owner decision or supervisor patrol".into(),
        expires_at: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn need(kind: NeedKind) -> Need {
        Need {
            kind,
            source: NeedSource::Session,
            note: "waiting".into(),
            question: None,
            options: Vec::new(),
            responsible: "owner".into(),
            wake_condition: "supervisor patrol".into(),
            expires_at: None,
        }
    }

    #[test]
    fn dispatch_moves_a_queued_ticket_to_running() {
        assert_eq!(
            transition(TicketStatus::Todo, &TicketAction::Dispatch),
            Ok(TicketStatus::Running)
        );
    }

    #[test]
    fn a_running_ticket_waits_when_the_worker_asks_something() {
        assert_eq!(
            transition(
                TicketStatus::Running,
                &TicketAction::Block(need(NeedKind::Input))
            ),
            Ok(TicketStatus::Waiting)
        );
        assert_eq!(
            transition(
                TicketStatus::Running,
                &TicketAction::Block(need(NeedKind::Approval))
            ),
            Ok(TicketStatus::Waiting)
        );
    }

    #[test]
    fn an_answer_puts_a_waiting_ticket_back_to_work() {
        assert_eq!(
            transition(TicketStatus::Waiting, &TicketAction::Resume),
            Ok(TicketStatus::Running)
        );
    }

    #[test]
    fn a_failure_queues_the_ticket_again() {
        assert_eq!(
            transition(TicketStatus::Running, &TicketAction::Retry),
            Ok(TicketStatus::Todo)
        );
        assert_eq!(
            transition(TicketStatus::Waiting, &TicketAction::Retry),
            Ok(TicketStatus::Todo)
        );
    }

    #[test]
    fn a_waiting_ticket_can_be_finished_as_done() {
        // Waiting on anything — an input, an approval, a review, an unblock
        // note — does not stop the Bot from closing the ticket as done.
        for kind in [
            NeedKind::Input,
            NeedKind::Approval,
            NeedKind::Review,
            NeedKind::Unblock,
        ] {
            let blocked = TicketAction::Block(need(kind));
            assert_eq!(
                transition(TicketStatus::Running, &blocked),
                Ok(TicketStatus::Waiting)
            );
            assert_eq!(
                transition(TicketStatus::Waiting, &TicketAction::Finish),
                Ok(TicketStatus::Done)
            );
        }
    }

    #[test]
    fn any_state_can_finish_or_cancel() {
        for status in [
            TicketStatus::Todo,
            TicketStatus::Running,
            TicketStatus::Waiting,
            TicketStatus::Done,
            TicketStatus::Cancelled,
        ] {
            assert_eq!(
                transition(status, &TicketAction::Finish),
                Ok(TicketStatus::Done)
            );
            assert_eq!(
                transition(status, &TicketAction::Cancel),
                Ok(TicketStatus::Cancelled)
            );
        }
    }

    #[test]
    fn a_finished_ticket_can_be_reopened() {
        for status in [TicketStatus::Done, TicketStatus::Cancelled] {
            assert_eq!(
                transition(status, &TicketAction::Dispatch),
                Ok(TicketStatus::Running)
            );
            assert_eq!(
                transition(status, &TicketAction::Resume),
                Ok(TicketStatus::Running)
            );
            assert_eq!(
                transition(status, &TicketAction::Retry),
                Ok(TicketStatus::Todo)
            );
            assert_eq!(
                transition(status, &TicketAction::Block(need(NeedKind::Input))),
                Ok(TicketStatus::Waiting)
            );
        }
    }

    #[test]
    fn every_action_lands_in_its_own_state() {
        assert_eq!(
            transition(TicketStatus::Running, &TicketAction::Dispatch),
            Ok(TicketStatus::Running)
        );
        assert_eq!(
            transition(TicketStatus::Todo, &TicketAction::Finish),
            Ok(TicketStatus::Done)
        );
    }

    #[test]
    fn a_reported_pull_request_waits_for_review_then_closes_on_merge() {
        let need = pr_review_need(Some("https://github.com/blankPen/Nia/pull/7"), false);
        assert_eq!(need.kind, NeedKind::Review);
        assert!(need.note.contains("https://github.com/blankPen/Nia/pull/7"));
        assert!(need.note.contains("待审核"), "{}", need.note);
        assert_eq!(
            transition(TicketStatus::Running, &TicketAction::Block(need)),
            Ok(TicketStatus::Waiting)
        );
        assert_eq!(
            transition(TicketStatus::Waiting, &TicketAction::Finish),
            Ok(TicketStatus::Done)
        );
        let merged = pr_review_need(Some("https://github.com/blankPen/Nia/pull/7"), true);
        assert_eq!(merged.kind, NeedKind::Review);
        assert!(merged.note.contains("已合并"), "{}", merged.note);
        let fallback = pr_review_need(None, false);
        assert_eq!(fallback.kind, NeedKind::Review);
        assert!(!fallback.note.trim().is_empty());
    }

    #[test]
    fn a_ticket_waits_for_a_person_once_it_runs_out_of_attempts() {
        assert_eq!(after_failure(1), TicketStatus::Todo);
        assert_eq!(after_failure(2), TicketStatus::Todo);
        assert_eq!(after_failure(MAX_ATTEMPTS), TicketStatus::Waiting);
        let need = unblock_need(3, "the build keeps failing");
        assert_eq!(need.kind, NeedKind::Unblock);
        assert!(need.question.unwrap().contains("build keeps failing"));
        // The note is what the inbox shows, so it has to carry the reason.
        assert!(need.note.contains("build keeps failing"), "{:?}", need.note);
    }
}
