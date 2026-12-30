//! How much evidence a ticket needs before it may close as `done`.
//!
//! The store holds the rule, the engine holds the evidence: a worker session
//! leaves a result behind, and the result is only good enough for the policy
//! the ticket was opened with. Keeping the rule in one place means the RPC
//! layer, the MCP tools and the engine all agree on what "done" means.

use nia_proto::bot::{real_pull_request_url, TicketCompletionPolicy, TicketResult, WorktreeRef};

/// What a manual confirmation records when the caller did not supply a
/// summary of its own: the ticket closed because a person said so, not
/// because the engine verified CI or a merge.
pub const MANUAL_CONFIRMATION_SUMMARY: &str = "用户确认手动完成（人工标记，未经引擎核验 CI 或合并）";

/// The user's instruction recorded when a local owner closes a verified
/// ticket by hand without quoting a message.
pub const MANUAL_CONFIRMATION_FALLBACK: &str = "用户手动确认完成";

/// Whether an actor may record a manual confirmation of a verified ticket.
fn may_confirm_by_hand(actor: &str) -> bool {
    actor == "bot" || is_human_actor(actor)
}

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
            if actor == "verified-delivery" {
                if !result.manual_confirmation && result.has_real_pull_request() && result.ci_passed {
                    Ok(())
                } else {
                    Err("done needs independently verified PR and CI evidence".into())
                }
            } else if result.manual_confirmation {
                if !may_confirm_by_hand(actor) {
                    Err("manual confirmation must come from the Bot or a person".into())
                } else if result.ci_passed || result.merged {
                    Err("manual confirmation must not claim CI passed or merged".into())
                } else if !result.has_real_pull_request() {
                    Err("manual confirmation needs an existing pull request".into())
                } else if result.user_instruction.as_deref().map(str::trim).is_none_or(str::is_empty) {
                    Err("manual confirmation needs the user's instruction".into())
                } else {
                    Ok(())
                }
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

/// Build the auditable result for closing a verified ticket by hand.
///
/// Keeps whatever PR and work evidence the ticket already carries (the
/// existing result first, or the PR recorded by delivery), lets a newly
/// supplied result fill gaps or add detail, and stamps it as a manual
/// confirmation with the person's instruction. CI and merge flags are never
/// carried over: a manual close is not an engine verification.
pub fn manual_verified_result(
    existing: Option<&TicketResult>,
    delivery_pull_request: Option<&str>,
    worktree: Option<&WorktreeRef>,
    provided: Option<&TicketResult>,
    user_instruction: &str,
) -> Result<TicketResult, String> {
    let instruction = user_instruction.trim();
    if instruction.is_empty() {
        return Err("manual confirmation needs the user's instruction".into());
    }
    let mut out = existing.map(TicketResult::sanitized).unwrap_or_default();
    if let Some(provided) = provided.map(TicketResult::sanitized) {
        if !provided.summary.trim().is_empty() {
            out.summary = provided.summary.trim().to_string();
        }
        if !provided.changed_files.is_empty() {
            out.changed_files = provided.changed_files;
        }
        if provided.worktree.as_deref().is_some_and(|path| !path.trim().is_empty()) {
            out.worktree = provided.worktree;
        }
        if provided.branch.as_deref().is_some_and(|branch| !branch.trim().is_empty()) {
            out.branch = provided.branch;
        }
        if !provided.commands.is_empty() {
            out.commands = provided.commands;
        }
        if !provided.checks.is_empty() {
            out.checks = provided.checks;
        }
        if !provided.artifacts.is_empty() {
            out.artifacts = provided.artifacts;
        }
        if provided.commit.as_deref().is_some_and(|commit| !commit.trim().is_empty()) {
            out.commit = provided.commit;
        }
        if let Some(pull_request) = provided.pull_request.as_deref().and_then(real_pull_request_url) {
            out.pull_request = Some(pull_request);
        }
    }
    if !out.has_real_pull_request() {
        out.pull_request = delivery_pull_request.and_then(real_pull_request_url);
    }
    if let Some(worktree) = worktree {
        if out.worktree.as_deref().is_none_or(|path| path.trim().is_empty()) {
            out.worktree = Some(worktree.path.clone());
        }
        if out.branch.as_deref().is_none_or(|branch| branch.trim().is_empty()) {
            out.branch = Some(worktree.branch.clone());
        }
    }
    if !out.has_real_pull_request() {
        return Err("核验型工单人工完成需要现有 PR 证据（工单结果或交付记录中要有真实 PR 链接）".into());
    }
    if out.summary.trim().is_empty() {
        out.summary = MANUAL_CONFIRMATION_SUMMARY.to_string();
    }
    out.manual_confirmation = true;
    out.user_instruction = Some(instruction.to_string());
    out.ci_passed = false;
    out.merged = false;
    Ok(out.sanitized())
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

    #[test]
    fn verified_pull_request_accepts_manual_confirmation_but_not_as_ci_or_merge() {
        let mut value = TicketResult {
            summary: "worker 说绿了".into(),
            pull_request: Some("https://github.com/blankPen/Nia/pull/190".into()),
            ci_passed: true,
            ..result()
        };
        assert!(check_completion(TicketCompletionPolicy::VerifiedPullRequest, Some(&value), "verified-delivery").is_ok());
        assert!(check_completion(TicketCompletionPolicy::VerifiedPullRequest, Some(&value), "bot").is_err());

        value.manual_confirmation = true;
        value.user_instruction = Some("把 NIA-79 标为 done".into());
        value.ci_passed = false;
        value.merged = false;
        assert!(check_completion(TicketCompletionPolicy::VerifiedPullRequest, Some(&value), "bot").is_ok());
        assert!(check_completion(TicketCompletionPolicy::VerifiedPullRequest, Some(&value), "owner").is_ok());
        assert!(check_completion(TicketCompletionPolicy::VerifiedPullRequest, Some(&value), "worker").is_err());
        assert!(check_completion(TicketCompletionPolicy::VerifiedPullRequest, Some(&value), "verified-delivery").is_err());

        let mut claimed_ci = value.clone();
        claimed_ci.ci_passed = true;
        assert!(check_completion(TicketCompletionPolicy::VerifiedPullRequest, Some(&claimed_ci), "bot").is_err());
        let mut claimed_merged = value.clone();
        claimed_merged.merged = true;
        assert!(check_completion(TicketCompletionPolicy::VerifiedPullRequest, Some(&claimed_merged), "bot").is_err());
        let mut no_words = value.clone();
        no_words.user_instruction = Some("  ".into());
        assert!(check_completion(TicketCompletionPolicy::VerifiedPullRequest, Some(&no_words), "bot").is_err());
        let mut no_manual_flag = value.clone();
        no_manual_flag.manual_confirmation = false;
        no_manual_flag.user_instruction = None;
        assert!(check_completion(TicketCompletionPolicy::VerifiedPullRequest, Some(&no_manual_flag), "bot").is_err());
        let no_pr = TicketResult {
            manual_confirmation: true,
            user_instruction: Some("收口".into()),
            ..result()
        };
        assert!(check_completion(TicketCompletionPolicy::VerifiedPullRequest, Some(&no_pr), "bot").is_err());
    }

    #[test]
    fn manual_verified_result_keeps_existing_evidence_and_never_claims_ci_or_merge() {
        let existing = TicketResult {
            summary: "worker 的总结".into(),
            pull_request: Some("https://github.com/blankPen/Nia/pull/190".into()),
            ci_passed: true,
            merged: true,
            checks: vec!["cargo test".into()],
            changed_files: vec!["crates/proto/src/bot.rs".into()],
            ..Default::default()
        };
        let worktree = WorktreeRef {
            path: "/worktrees/nia-79".into(),
            branch: "nia/NIA-79".into(),
        };
        let manual = manual_verified_result(
            Some(&existing),
            Some("https://github.com/blankPen/Nia/pull/191"),
            Some(&worktree),
            None,
            "  把 NIA-79 标为 done  ",
        )
        .unwrap();
        assert!(manual.manual_confirmation);
        assert_eq!(manual.user_instruction.as_deref(), Some("把 NIA-79 标为 done"));
        assert!(!manual.ci_passed);
        assert!(!manual.merged);
        assert_eq!(manual.pull_request.as_deref(), Some("https://github.com/blankPen/Nia/pull/190"));
        assert_eq!(manual.summary, "worker 的总结");
        assert_eq!(manual.checks, vec!["cargo test".to_string()]);
        assert_eq!(manual.worktree.as_deref(), Some("/worktrees/nia-79"));
        assert_eq!(manual.branch.as_deref(), Some("nia/NIA-79"));

        let provided = TicketResult {
            summary: "人工核对后的总结".into(),
            pull_request: Some("https://github.com/blankPen/Nia/pull/192".into()),
            ci_passed: true,
            merged: true,
            ..Default::default()
        };
        let merged = manual_verified_result(Some(&existing), None, None, Some(&provided), "收口").unwrap();
        assert_eq!(merged.summary, "人工核对后的总结");
        assert_eq!(merged.pull_request.as_deref(), Some("https://github.com/blankPen/Nia/pull/192"));
        assert!(!merged.ci_passed);
        assert!(!merged.merged);

        // Old bug: ticket result has no PR link, but delivery recorded one.
        let from_delivery = manual_verified_result(
            None,
            Some("https://github.com/blankPen/Nia/pull/193"),
            Some(&worktree),
            None,
            "收口",
        )
        .unwrap();
        assert_eq!(from_delivery.pull_request.as_deref(), Some("https://github.com/blankPen/Nia/pull/193"));
        assert_eq!(from_delivery.summary, MANUAL_CONFIRMATION_SUMMARY);
        assert_eq!(from_delivery.worktree.as_deref(), Some("/worktrees/nia-79"));

        assert!(manual_verified_result(None, None, None, None, "收口").is_err());
        assert!(manual_verified_result(None, Some("https://github.com/example/repo/pull/7"), None, None, "收口").is_err());
        assert!(manual_verified_result(Some(&existing), None, None, None, "   ").is_err());
    }
}
