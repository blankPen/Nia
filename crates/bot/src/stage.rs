//! Derived ticket stages.

use nia_proto::bot::{Need, TicketStatus};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TicketStage {
    Intake,
    Planned,
    Queued,
    Executing,
    Blocked,
    Review,
    Delivery,
    Monitoring,
    Completed,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StageFacts {
    pub has_project: bool,
    pub has_worker: bool,
    pub worker_finished: bool,
    pub has_pr: bool,
    pub external_pending: bool,
}

/// Derive the user-facing stage from persisted facts. This is intentionally a
/// pure function so every caller reaches the same answer.
pub fn derive(status: TicketStatus, need: Option<&Need>, facts: StageFacts) -> TicketStage {
    if status == TicketStatus::Cancelled {
        return TicketStage::Cancelled;
    }
    if status == TicketStatus::Done {
        return TicketStage::Completed;
    }
    if need.is_some() {
        return TicketStage::Blocked;
    }
    if facts.external_pending {
        return TicketStage::Monitoring;
    }
    if facts.has_pr {
        return TicketStage::Delivery;
    }
    if facts.worker_finished {
        return TicketStage::Review;
    }
    if status == TicketStatus::Running && facts.has_worker {
        return TicketStage::Executing;
    }
    if status == TicketStatus::Todo && !facts.has_project {
        return TicketStage::Intake;
    }
    if status == TicketStatus::Todo && facts.has_project {
        return TicketStage::Queued;
    }
    TicketStage::Planned
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stage_is_derived_in_priority_order() {
        let facts = StageFacts {
            has_project: true,
            has_worker: true,
            has_pr: true,
            ..Default::default()
        };
        assert_eq!(
            derive(TicketStatus::Running, None, facts),
            TicketStage::Delivery
        );
        assert_eq!(
            derive(TicketStatus::Done, None, facts),
            TicketStage::Completed
        );
        assert_eq!(
            derive(TicketStatus::Waiting, None, StageFacts::default()),
            TicketStage::Planned
        );
    }
}
