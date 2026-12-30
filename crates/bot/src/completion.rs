//! How much evidence a ticket needs before it may close as `done`.
//!
//! The store holds the rule, the engine holds the evidence: a worker session
//! leaves a result behind, and the result is only good enough for the policy
//! the ticket was opened with. Keeping the rule in one place means the RPC
//! layer, the MCP tools and the engine all agree on what "done" means.

use nia_proto::bot::{TicketCompletionPolicy, TicketResult};

/// Whether an actor is a person rather than an agent.
///
/// A Bot closing its own ticket counts as the Bot; a person clicking "close"
/// in their own UI does not.
pub fn is_human_actor(actor: &str) -> bool {
    matches!(actor, "owner" | "human")
}

/// Whether the ticket may close as `done` under this policy.
///
/// `result` is the evidence on hand — the worker's own report, whether it was
/// recorded earlier or is being written together with the close. `actor` is
/// who is closing.
pub fn check_completion(
    policy: TicketCompletionPolicy,
    result: Option<&TicketResult>,
    actor: &str,
) -> Result<(), String> {
    let Some(result) = result.filter(|result| !result.is_empty()) else {
        return Err("done needs a result: record the worker's result first".into());
    };
    match policy {
        // The worker's own report of a finished result is enough.
        TicketCompletionPolicy::WorkerReport => Ok(()),
        // A check — a test run, a build, a lint — must have passed.
        TicketCompletionPolicy::CommandPass => {
            if result.checks.is_empty() {
                Err("done needs a passing check: record the check that ran".into())
            } else {
                Ok(())
            }
        }
        // A person has to look at the result and accept it.
        TicketCompletionPolicy::HumanReview => {
            if is_human_actor(actor) {
                Ok(())
            } else {
                Err("done needs a person to accept the result before it closes".into())
            }
        }
        TicketCompletionPolicy::PullRequestCreated => {
            if result.has_real_pull_request() {
                Ok(())
            } else {
                Err("done needs a pull request".into())
            }
        }
        TicketCompletionPolicy::VerifiedPullRequest => {
            if actor == "verified-delivery" && result.has_real_pull_request() && result.ci_passed {
                Ok(())
            } else {
                Err("done needs independently verified PR and CI evidence".into())
            }
        }
        TicketCompletionPolicy::PullRequestMerged => {
            if result.has_real_pull_request() && result.merged && result.ci_passed {
                Ok(())
            } else {
                Err("done needs a merged pull request with passing CI".into())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn result() -> TicketResult {
        TicketResult {
            summary: "改了超时".into(),
            ..Default::default()
        }
    }

    #[test]
    fn a_worker_report_is_enough_under_the_worker_report_policy() {
        assert!(check_completion(
            TicketCompletionPolicy::WorkerReport,
            Some(&result()),
            "bot"
        )
        .is_ok());
    }

    #[test]
    fn no_result_is_never_enough() {
        for policy in [
            TicketCompletionPolicy::WorkerReport,
            TicketCompletionPolicy::CommandPass,
            TicketCompletionPolicy::HumanReview,
        ] {
            assert!(check_completion(policy, None, "owner").is_err());
            assert!(check_completion(policy, Some(&TicketResult::default()), "owner").is_err());
        }
    }

    #[test]
    fn a_command_pass_policy_wants_a_check_that_ran() {
        let mut without = result();
        assert!(check_completion(TicketCompletionPolicy::CommandPass, Some(&without), "bot").is_err());
        without.checks.push("cargo test --workspace".into());
        assert!(check_completion(TicketCompletionPolicy::CommandPass, Some(&without), "bot").is_ok());
    }

    #[test]
    fn a_human_review_policy_wants_a_person() {
        assert!(check_completion(TicketCompletionPolicy::HumanReview, Some(&result()), "bot").is_err());
        assert!(check_completion(TicketCompletionPolicy::HumanReview, Some(&result()), "worker").is_err());
        assert!(check_completion(TicketCompletionPolicy::HumanReview, Some(&result()), "owner").is_ok());
    }

    #[test]
    fn only_a_person_counts_as_a_person() {
        assert!(is_human_actor("owner"));
        assert!(is_human_actor("human"));
        assert!(!is_human_actor("bot"));
        assert!(!is_human_actor("worker"));
        assert!(!is_human_actor("auto"));
    }

    #[test]
    fn pull_request_policies_require_the_declared_evidence() {
        let mut value = result();
        assert!(check_completion(TicketCompletionPolicy::PullRequestCreated, Some(&value), "bot").is_err());
        value.pull_request = Some("https://github.com/example/repo/pull/7".into());
        assert!(check_completion(TicketCompletionPolicy::PullRequestCreated, Some(&value), "bot").is_err());
        value.pull_request = Some("https://github.com/blankPen/Nia/pull/190".into());
        assert!(check_completion(TicketCompletionPolicy::PullRequestCreated, Some(&value), "bot").is_ok());
        assert!(check_completion(TicketCompletionPolicy::PullRequestMerged, Some(&value), "bot").is_err());
        value.ci_passed = true;
        value.merged = true;
        assert!(check_completion(TicketCompletionPolicy::PullRequestMerged, Some(&value), "bot").is_ok());
    }
}
