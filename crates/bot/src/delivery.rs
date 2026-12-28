//! Platform-neutral delivery state for pull requests and external checks.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use nia_proto::bot::{Ticket, TicketResult};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DeliveryStage {
    Before,
    Delivery,
    Monitoring,
    Completed,
    Blocked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryRecord {
    pub ticket_id: String,
    pub stage: DeliveryStage,
    pub pull_request: Option<String>,
    pub ci_passed: bool,
    pub review_pending: bool,
    pub merged: bool,
    pub updated_at: DateTime<Utc>,
}

impl DeliveryRecord {
    pub fn can_complete(&self) -> bool {
        self.merged && !self.review_pending && self.ci_passed
    }
}

/// Evidence required before a worker result may enter PR delivery.
pub fn before_delivery(ticket: &Ticket, result: &TicketResult) -> Result<(), String> {
    if result.summary.trim().is_empty() {
        return Err("missing worker summary".into());
    }
    // A pull request already merged carries the change in the base branch;
    // there is no remaining diff to require from the worktree.
    if result.changed_files.is_empty() && !result.merged {
        return Err("missing changed files".into());
    }
    if let Some(worktree) = ticket.worktree.as_ref() {
        if result.worktree.as_deref() != Some(worktree.path.as_str()) {
            return Err("worker result worktree does not match ticket worktree".into());
        }
        if result.branch.as_deref() != Some(worktree.branch.as_str()) {
            return Err("worker result branch does not match ticket branch".into());
        }
    }
    if ticket.done_means.trim().is_empty() && result.checks.is_empty() {
        return Err("missing acceptance evidence".into());
    }
    if ticket.completion_policy == nia_proto::bot::TicketCompletionPolicy::PullRequestCreated
        || ticket.completion_policy == nia_proto::bot::TicketCompletionPolicy::PullRequestMerged
    {
        if result.pull_request.is_none() {
            return Err("missing pull request".into());
        }
    }
    Ok(())
}

/// Fold an external PR/CI/review observation into the neutral delivery state.
/// Unknown events are ignored so a newer provider event cannot corrupt an
/// older engine's state.  This function never marks a ticket merged or closes
/// it by itself.
pub fn apply_after_event(mut record: DeliveryRecord, kind: &str, now: DateTime<Utc>) -> DeliveryRecord {
    match kind {
        "pr_created" => { record.stage = DeliveryStage::Delivery; }
        "ci_passed" => { record.ci_passed = true; record.stage = DeliveryStage::Monitoring; }
        "ci_failed" => { record.ci_passed = false; record.stage = DeliveryStage::Blocked; }
        "review_changes_requested" | "review_comment" => {
            record.review_pending = true;
            record.stage = DeliveryStage::Blocked;
        }
        "review_approved" => { record.review_pending = false; record.stage = DeliveryStage::Monitoring; }
        "pr_merged" => {
            record.merged = true;
            record.stage = DeliveryStage::Completed;
        }
        "pr_closed" if !record.merged => { record.stage = DeliveryStage::Blocked; }
        "conflict" => { record.stage = DeliveryStage::Blocked; }
        _ => {}
    }
    record.updated_at = now;
    record
}

/// Durable bookkeeping for the engine's background PR tracker: the last
/// provider answer (or error) and when this ticket is due for another look.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrTrackingRecord {
    pub ticket_id: String,
    pub pull_request: Option<String>,
    pub head_sha: Option<String>,
    pub state: Option<String>,
    pub last_error: Option<String>,
    pub failures: u32,
    pub last_checked_at: DateTime<Utc>,
    pub next_check_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryEvent {
    pub event_id: String,
    pub ticket_id: String,
    pub kind: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull_request: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    pub received_at: DateTime<Utc>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completion_requires_merge_ci_and_no_review() {
        let mut record = DeliveryRecord {
            ticket_id: "NIA-1".into(),
            stage: DeliveryStage::Delivery,
            pull_request: Some("https://example/pr/1".into()),
            ci_passed: true,
            review_pending: false,
            merged: true,
            updated_at: Utc::now(),
        };
        assert!(record.can_complete());
        record.review_pending = true;
        assert!(!record.can_complete());
    }

    #[test]
    fn before_delivery_requires_summary_and_changed_files() {
        let ticket = Ticket { id: "NIA-1".into(), bot_id: "b".into(), number: 1, branch_slug: String::new(),
            title: "task".into(), brief: "brief".into(), done_means: "tests pass".into(),
            request: "request".into(), status: nia_proto::bot::TicketStatus::Running,
            need: None, project: nia_proto::bot::ProjectBinding { space_id: "s".into(), alias: "a".into(), base_branch: "main".into(), checkout: nia_proto::bot::CheckoutMode::Worktree, instructions: String::new() },
            worker_chat_id: None, worktree: None, attempt: 1, created_at: Utc::now(), updated_at: Utc::now(), closed_at: None, result: None, completion_policy: nia_proto::bot::TicketCompletionPolicy::WorkerReport, archived: false };
        assert!(before_delivery(&ticket, &TicketResult::default()).is_err());
        let result = TicketResult { summary: "done".into(), changed_files: vec!["src/lib.rs".into()], checks: vec!["cargo test: passed".into()], ..Default::default() };
        assert!(before_delivery(&ticket, &result).is_ok());
        // A merged PR needs no local diff: the change already landed.
        let merged = TicketResult {
            summary: "merged".into(),
            pull_request: Some("https://example/pr/1".into()),
            merged: true,
            checks: vec!["cargo test: passed".into()],
            ..Default::default()
        };
        assert!(before_delivery(&ticket, &merged).is_ok());
    }

    #[test]
    fn after_delivery_events_are_idempotent_facts() {
        let now = Utc::now();
        let record = DeliveryRecord { ticket_id: "tk".into(), stage: DeliveryStage::Delivery,
            pull_request: Some("pr".into()), ci_passed: false, review_pending: false,
            merged: false, updated_at: now };
        let failed = apply_after_event(record.clone(), "ci_failed", now);
        assert_eq!(failed.stage, DeliveryStage::Blocked);
        assert!(!failed.can_complete());
        let merged = apply_after_event(failed, "pr_merged", now);
        assert!(merged.merged);
        assert_eq!(merged.stage, DeliveryStage::Completed);
        // A duplicate merge event leaves the same semantic state.
        assert_eq!(apply_after_event(merged.clone(), "pr_merged", now), merged);
    }
}
