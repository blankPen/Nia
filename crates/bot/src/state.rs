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
//!   the ticket's `done_means`. A closed ticket stays closed, so work that is
//!   not finished needs a new ticket.
//! * A failure does not end a ticket. It queues it again (`attempt` grows)
//!   until the attempt limit, and then waits for a person.

use nia_proto::bot::{Need, NeedKind, TicketStatus};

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

impl TicketAction {
    /// The audit-trail kind this action is recorded under.
    pub fn kind(&self) -> &'static str {
        match self {
            TicketAction::Dispatch => "dispatched",
            TicketAction::Block(_) => "status",
            TicketAction::Resume => "status",
            TicketAction::Finish => "status",
            TicketAction::Retry => "status",
            TicketAction::Cancel => "status",
        }
    }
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

/// Where a ticket goes next, or why it may not go there.
pub fn transition(
    current: TicketStatus,
    action: &TicketAction,
) -> Result<TicketStatus, TransitionError> {
    let refuse = |reason: &str| TransitionError {
        from: current,
        action: action_name(action),
        reason: reason.to_string(),
    };
    match (current, action) {
        (TicketStatus::Todo, TicketAction::Dispatch) => Ok(TicketStatus::Running),
        (TicketStatus::Todo, TicketAction::Cancel) => Ok(TicketStatus::Cancelled),
        (TicketStatus::Running, TicketAction::Block(_)) => Ok(TicketStatus::Waiting),
        (TicketStatus::Running, TicketAction::Finish) => Ok(TicketStatus::Done),
        (TicketStatus::Running, TicketAction::Retry) => Ok(TicketStatus::Todo),
        (TicketStatus::Running, TicketAction::Cancel) => Ok(TicketStatus::Cancelled),
        (TicketStatus::Waiting, TicketAction::Resume) => Ok(TicketStatus::Running),
        (TicketStatus::Waiting, TicketAction::Finish) => Ok(TicketStatus::Done),
        (TicketStatus::Waiting, TicketAction::Retry) => Ok(TicketStatus::Todo),
        (TicketStatus::Waiting, TicketAction::Cancel) => Ok(TicketStatus::Cancelled),
        (TicketStatus::Done, _) | (TicketStatus::Cancelled, _) => Err(refuse(
            "it is finished; a finished ticket stays finished",
        )),
        (TicketStatus::Todo, TicketAction::Block(_)) => {
            Err(refuse("it has not been dispatched yet"))
        }
        (TicketStatus::Todo, TicketAction::Finish) => Err(refuse("it never ran")),
        (TicketStatus::Todo, TicketAction::Resume) => Err(refuse("it is not waiting")),
        (TicketStatus::Todo, TicketAction::Retry) => Err(refuse("it is already queued")),
        (TicketStatus::Running, TicketAction::Dispatch) => {
            Err(refuse("a worker is already running on it"))
        }
        (TicketStatus::Running, TicketAction::Resume) => Err(refuse("it is not waiting")),
        (TicketStatus::Waiting, TicketAction::Dispatch) => {
            Err(refuse("it has a worker; wait for it to finish"))
        }
        (TicketStatus::Waiting, TicketAction::Block(_)) => {
            Err(refuse("it is already waiting on something"))
        }
    }
}

fn action_name(action: &TicketAction) -> &'static str {
    match action {
        TicketAction::Dispatch => "dispatch",
        TicketAction::Block(_) => "block",
        TicketAction::Resume => "resume",
        TicketAction::Finish => "finish",
        TicketAction::Retry => "retry",
        TicketAction::Cancel => "cancel",
    }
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
        note: format!("It failed {attempt} times and needs a decision: {short}"),
        question: Some(detail.to_string()),
        options: Vec::new(),
        responsible: "owner".into(),
        wake_condition: "owner decision or supervisor patrol".into(),
        expires_at: None,
    }
}

/// Whether a ticket is waiting on a person (as opposed to waiting on the
/// outside world).
pub fn waits_on_a_person(need: &Need) -> bool {
    matches!(need.kind, NeedKind::Input | NeedKind::Approval | NeedKind::Review)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn need(kind: NeedKind) -> Need {
        Need {
            kind,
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
    fn only_the_bot_finishes_a_ticket() {
        assert_eq!(
            transition(TicketStatus::Running, &TicketAction::Finish),
            Ok(TicketStatus::Done)
        );
        assert_eq!(
            transition(TicketStatus::Waiting, &TicketAction::Finish),
            Ok(TicketStatus::Done)
        );
        // A ticket that never ran cannot be finished.
        assert!(transition(TicketStatus::Todo, &TicketAction::Finish).is_err());
    }

    #[test]
    fn anything_can_be_cancelled_but_a_finished_ticket_cannot() {
        for status in [
            TicketStatus::Todo,
            TicketStatus::Running,
            TicketStatus::Waiting,
        ] {
            assert_eq!(
                transition(status, &TicketAction::Cancel),
                Ok(TicketStatus::Cancelled)
            );
        }
        for status in [TicketStatus::Done, TicketStatus::Cancelled] {
            assert!(transition(status, &TicketAction::Cancel).is_err());
            assert!(transition(status, &TicketAction::Retry).is_err());
            assert!(transition(status, &TicketAction::Dispatch).is_err());
        }
    }

    #[test]
    fn illegal_transitions_are_refused_with_a_reason() {
        let error = transition(TicketStatus::Running, &TicketAction::Dispatch).unwrap_err();
        assert_eq!(error.from, TicketStatus::Running);
        assert_eq!(error.action, "dispatch");
        assert!(error.reason.contains("already running"));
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

    #[test]
    fn only_some_needs_wait_on_a_person() {
        assert!(waits_on_a_person(&need(NeedKind::Input)));
        assert!(waits_on_a_person(&need(NeedKind::Approval)));
        assert!(waits_on_a_person(&need(NeedKind::Review)));
        assert!(!waits_on_a_person(&need(NeedKind::Unblock)));
        assert!(!waits_on_a_person(&need(NeedKind::External)));
    }
}
