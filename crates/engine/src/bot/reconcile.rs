//! Deterministic reconciliation of derived delivery state.

use std::path::Path;
use std::process::Command;

use chrono::Utc;
use nia_bot::BotStore;
use nia_proto::bot::{NeedKind, Ticket, TicketCompletionPolicy, TicketStatus};

use super::BotDeps;

fn git_ok(root: &str, args: &[&str]) -> bool {
    Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .is_ok_and(|output| output.status.success())
}

fn git_lines(root: &str, args: &[&str]) -> Vec<String> {
    Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| {
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .map(|line| line.trim().to_owned())
                .filter(|line| !line.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// The pull request number named by a provider URL (`/pull/176`,
/// `/-/merge_requests/42`, `/pull-requests/7`).
pub(crate) fn pull_request_number(url: &str) -> Option<u64> {
    let path = url
        .split(['?', '#'])
        .next()
        .unwrap_or(url)
        .trim_end_matches('/');
    let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    parts.windows(2).find_map(|pair| {
        matches!(pair[0], "pull" | "merge_requests" | "pull-requests")
            .then(|| pair[1].parse::<u64>().ok())
            .flatten()
    })
}

/// Whether local Git history proves pull request `number` was merged into the
/// project's base branch.
///
/// The provider watcher is the primary source of merge events, but it can be
/// unavailable (no `gh`, no network, a removed worktree, a renamed head
/// branch). The repository itself still records the merge: a GitHub merge
/// commit names `#N` in its subject, and the ticket branch is an ancestor of
/// the base branch afterwards. Both facts together are required so an
/// unrelated mention of `#N` cannot close a ticket.
pub(crate) fn pr_merged_locally(
    root: &str,
    base_branch: &str,
    branch: Option<&str>,
    number: u64,
) -> bool {
    if !Path::new(root).is_dir() {
        return false;
    }
    let base = base_branch.trim().trim_start_matches("origin/");
    if base.is_empty() {
        return false;
    }
    let mut base_refs = vec![format!("origin/{base}"), base.to_owned()];
    base_refs.dedup();
    let merge_subject = format!("Merge pull request #{number} ");
    let squash_suffix = format!("(#{number})");
    for base_ref in base_refs {
        if !git_ok(root, &["rev-parse", "--verify", "--quiet", &base_ref]) {
            continue;
        }
        let needle = format!("#{number}");
        let mentioned = git_lines(
            root,
            &["log", &base_ref, "--format=%s", &format!("--grep={needle}")],
        )
        .iter()
        .any(|subject| {
            subject.starts_with(&merge_subject) || subject.trim_end().ends_with(&squash_suffix)
        });
        if !mentioned {
            continue;
        }
        let contained = match branch.map(str::trim).filter(|name| !name.is_empty()) {
            Some(branch)
                if git_ok(
                    root,
                    &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch}")],
                ) =>
            {
                git_ok(
                    root,
                    &[
                        "merge-base",
                        "--is-ancestor",
                        &format!("refs/heads/{branch}"),
                        &base_ref,
                    ],
                )
            }
            // No local branch left to check: the merge commit naming this
            // pull request is the evidence.
            _ => true,
        };
        if contained {
            return true;
        }
    }
    false
}

/// The repository to read Git history from: the ticket's worktree when it is
/// still on disk, else the project space's checkout the worktree was cut from.
/// Worktrees are cleaned once their dispatch is over, but the space checkout
/// stays and shares the repository's branches and `origin/<base>` refs, so a
/// cleaned worktree must not hide the merge commit from reconciliation.
fn repo_root(worktree: Option<&str>, space: Option<&str>) -> Option<String> {
    [worktree, space].into_iter().flatten().find_map(|path| {
        let path = path.trim_end_matches('/');
        (!path.is_empty() && Path::new(path).is_dir()).then(|| path.to_owned())
    })
}

fn repo_root_for(deps: &BotDeps, ticket: &Ticket) -> Option<String> {
    let space = deps
        .workspace
        .space(&ticket.project.space_id)
        .ok()
        .flatten();
    repo_root(
        ticket.worktree.as_ref().map(|worktree| worktree.path.as_str()),
        space.as_ref().map(|space| space.path.as_str()),
    )
}

/// Whether the local repository proves `pull_request` was merged into the
/// ticket's base branch.
pub(crate) fn pr_merged_evidence(deps: &BotDeps, ticket: &Ticket, pull_request: &str) -> bool {
    if nia_proto::bot::real_pull_request_url(pull_request).is_none() {
        return false;
    }
    if ticket
        .result
        .as_ref()
        .is_some_and(|result| result.sanitized().merged)
    {
        return true;
    }
    let Some(number) = pull_request_number(pull_request) else {
        return false;
    };
    let Some(root) = repo_root_for(deps, ticket) else {
        return false;
    };
    let branch = ticket.worktree.as_ref().map(|worktree| worktree.branch.as_str());
    pr_merged_locally(&root, &ticket.project.base_branch, branch, number)
}

/// Rebuild delivery records from ticket evidence before scheduling new work.
/// This is intentionally conservative: a worker report creates a review
/// record, but never closes a ticket by itself.
pub fn reconcile(deps: &BotDeps) {
    let tickets = match deps.bot.store().all_tickets() {
        Ok(tickets) => tickets,
        Err(error) => {
            tracing::warn!(target: "nia::bot", %error, "reconcile: cannot read tickets");
            return;
        }
    };
    let mut changed = false;
    let mut changed_tickets: Vec<String> = Vec::new();
    for ticket in &tickets {
        if super::verified::enabled(ticket) {
            continue;
        }
        let local_merged = !ticket.status.is_closed()
            && ticket
                .result
                .as_ref()
                .and_then(|result| result.pull_request.as_deref())
                .is_some_and(|url| pr_merged_evidence(deps, ticket, url));
        let worker_active = crate::bot::binder::worker_is_active(deps, ticket);
        if reconcile_ticket(deps.bot.store(), ticket, local_merged, worker_active) {
            changed = true;
            changed_tickets.push(ticket.id.clone());
        }
    }
    if changed {
        deps.bot.notify();
        crate::activity::info("bot", "reconcile.done", format!("状态核对更新了 {} 个工单", changed_tickets.len()))
            .data(serde_json::json!({"changed": changed_tickets}))
            .emit();
    }
}

fn reconcile_ticket(
    store: &BotStore,
    ticket: &Ticket,
    local_merged: bool,
    worker_active: bool,
) -> bool {
    reconcile_delivery_record(store, ticket, local_merged);
    reconcile_ticket_status(store, ticket, worker_active)
}

fn reconcile_delivery_record(store: &BotStore, ticket: &Ticket, local_merged: bool) {
    let Some(result) = ticket.result.as_ref() else {
        return;
    };
    if result.pull_request.is_none() {
        return;
    }
    let previous = store.delivery_record(&ticket.id).ok().flatten();
    let merged =
        result.merged || local_merged || previous.as_ref().is_some_and(|record| record.merged);
    let ci_passed = result.ci_passed || previous.as_ref().is_some_and(|record| record.ci_passed);
    let review_pending = previous.as_ref().is_some_and(|record| record.review_pending);
    let stage = if merged {
        nia_bot::DeliveryStage::Completed
    } else if previous
        .as_ref()
        .is_some_and(|record| record.stage == nia_bot::DeliveryStage::Blocked)
    {
        nia_bot::DeliveryStage::Blocked
    } else if ci_passed {
        nia_bot::DeliveryStage::Monitoring
    } else {
        nia_bot::DeliveryStage::Delivery
    };
    let _ = store.upsert_delivery(&nia_bot::DeliveryRecord {
        ticket_id: ticket.id.clone(),
        stage,
        pull_request: result.pull_request.clone(),
        ci_passed,
        review_pending,
        merged,
        updated_at: Utc::now(),
    });
}

/// Move an open ticket to the status its delivery evidence implies: a merged
/// PR closes a `worker-report` or `pull-request-merged` ticket, and an open PR
/// puts a finished ticket into review instead of leaving it in `running`.
///
/// A ticket with a live dispatch or an active worker session is left alone:
/// its worker may still be working on it. The lease alone is not enough —
/// after an engine restart (or a resumed turn whose lease is gone) the
/// session keeps working while `live_dispatch` is empty; forcing such a
/// ticket to waiting(review) here makes the projection flip it back to
/// running on the next session fact, flapping every patrol.
pub(crate) fn reconcile_ticket_status(
    store: &BotStore,
    ticket: &Ticket,
    worker_active: bool,
) -> bool {
    if ticket.status.is_closed() || ticket.status == TicketStatus::Todo || ticket.paused
        || super::verified::enabled(ticket)
    {
        return false;
    }
    if worker_active || store.live_dispatch(&ticket.id).ok().flatten().is_some() {
        return false;
    }
    let Some(result) = ticket.result.as_ref() else {
        return false;
    };
    let Some(pull_request) = result.pull_request.as_deref() else {
        return false;
    };
    let delivery = store.delivery_record(&ticket.id).ok().flatten();
    let merged = result.merged || delivery.as_ref().is_some_and(|record| record.merged);
    let ci_passed =
        result.ci_passed || delivery.as_ref().is_some_and(|record| record.ci_passed);
    let review_pending = delivery.as_ref().is_some_and(|record| record.review_pending);
    let mut evidence = result.clone();
    evidence.ci_passed = ci_passed;
    evidence.merged = merged;
    if merged
        && matches!(
            ticket.completion_policy,
            TicketCompletionPolicy::WorkerReport | TicketCompletionPolicy::PullRequestMerged
        )
    {
        let can_complete = match ticket.completion_policy {
            TicketCompletionPolicy::WorkerReport => true,
            TicketCompletionPolicy::PullRequestMerged => ci_passed && !review_pending,
            _ => false,
        };
        if can_complete {
            match store.complete_ticket(&ticket.id, &evidence, "delivery") {
                Ok(_) => return true,
                Err(error) => {
                    tracing::warn!(target: "nia::bot", ticket = %ticket.id, %error, "reconcile: cannot close merged ticket");
                }
            }
        }
    }
    // The ticket is not done (the PR is still open, CI or review is pending,
    // or a person has to accept it). Keep the review note in step with what
    // the delivery evidence says — a merged PR that cannot close under the
    // ticket's policy must say so instead of still claiming it awaits merge.
    if ticket.status == TicketStatus::Waiting {
        let owns_wait = ticket
            .need
            .as_ref()
            .is_some_and(|need| need.kind == NeedKind::Review);
        if owns_wait {
            let need = nia_bot::state::pr_review_need(Some(pull_request), merged);
            // While the PR is still open, keep the review note the worker's
            // completion left (e.g. "worker 已完成，等待审核或合并") instead of
            // replacing that receipt with a generic PR-created note on every
            // patrol. Once the PR merges the note must say so, and a waiting
            // review gate without a usable note still gets one.
            let current_note_missing = ticket
                .need
                .as_ref()
                .is_none_or(|need| need.note.trim().is_empty());
            let should_update =
                current_note_missing || (merged && ticket.need.as_ref() != Some(&need));
            if should_update && store.update_waiting_need(&ticket.id, need, "auto").is_ok() {
                return true;
            }
        }
        return false;
    }
    if ticket.status != TicketStatus::Running {
        return false;
    }
    let need = nia_bot::state::pr_review_need(Some(pull_request), merged);
    store
        .set_current_ticket_status(ticket, TicketStatus::Waiting, Some(need), "auto")
        .is_ok()
}

/// Apply one provider observation exactly once.  A provider may redeliver the
/// same webhook, so the event ledger is claimed before any ticket mutation.
pub fn apply_delivery_event(
    deps: &BotDeps,
    event: &nia_bot::DeliveryEvent,
) -> Result<(), crate::EngineError> {
    let store = deps.bot.store();
    let ticket = store
        .ticket(&event.ticket_id)?
        .ok_or_else(|| crate::EngineError::Other(format!("delivery ticket missing: {}", event.ticket_id)))?;
    if super::verified::enabled(&ticket) || !store.claim_delivery_event(event)? {
        return Ok(());
    }
    let previous = ticket.result.clone().unwrap_or_default().sanitized();
    let previous_record = store.delivery_record(&ticket.id)?;
    let mut record = nia_bot::DeliveryRecord {
        ticket_id: ticket.id.clone(),
        stage: nia_bot::DeliveryStage::Delivery,
        pull_request: previous
            .pull_request
            .clone()
            .or_else(|| previous_record.as_ref().and_then(|record| record.pull_request.clone())),
        ci_passed: previous.ci_passed || previous_record.as_ref().is_some_and(|record| record.ci_passed),
        review_pending: previous_record.as_ref().is_some_and(|record| record.review_pending),
        merged: previous.merged || previous_record.as_ref().is_some_and(|record| record.merged),
        updated_at: event.received_at,
    };
    if let Some(url) = event
        .pull_request
        .as_deref()
        .and_then(nia_proto::bot::real_pull_request_url)
    {
        record.pull_request = Some(url);
    }
    record = nia_bot::delivery::apply_after_event(record, &event.kind, event.received_at);
    let mut result = previous;
    result.pull_request = record.pull_request.clone();
    result.ci_passed = record.ci_passed;
    result.merged = record.merged;
    if !result.is_empty() {
        store.record_result(&ticket.id, &result, "delivery")?;
    }
    store.upsert_delivery(&record)?;
    store.append_event(&nia_proto::bot::TicketEvent {
        id: 0,
        ticket_id: ticket.id.clone(),
        at: event.received_at,
        kind: "delivery".into(),
        actor: "delivery".into(),
        data: serde_json::json!({ "eventId": &event.event_id, "kind": &event.kind, "summary": &event.summary, "pullRequest": &event.pull_request, "source": &event.source }),
    })?;
    let kind = event.kind.as_str();
    let anomaly = matches!(
        kind,
        "conflict" | "ci_failed" | "review_changes_requested" | "pr_closed"
    );
    let action;
    if !ticket.status.is_closed() {
        let active_session =
            crate::bot::binder::worker_is_active(deps, &ticket)
                || deps.bot.store().live_dispatch(&ticket.id)?.is_some();
        let auto_retry = matches!(
            kind,
            "ci_failed" | "review_changes_requested" | "conflict"
        );
        let delivery_complete = if ticket.completion_policy
            == nia_proto::bot::TicketCompletionPolicy::PullRequestCreated
        {
            record.pull_request.is_some()
        } else {
            record.can_complete()
        };
        let closes = (kind == "pr_merged"
            && ticket.completion_policy
                == nia_proto::bot::TicketCompletionPolicy::PullRequestMerged
            || kind == "pr_created"
                && ticket.completion_policy
                    == nia_proto::bot::TicketCompletionPolicy::PullRequestCreated)
            && delivery_complete;
        if auto_retry && !active_session && !closes {
            // The delivery observation requests another round; fail the
            // current attempt and let the scheduler continue in the same
            // worker. A worker that is still executing is never disturbed.
            let _ = crate::bot::dispatch::note_worker_failure(
                deps, &ticket.id, ticket.worker_chat_id.as_deref(), None, &event.summary,
            );
            action = format!(
                "已自动在同一 worker 会话续作修复（第 {} 次）",
                ticket.attempt.saturating_add(1)
            );
        } else {
            // Delivery only updates evidence; the projection decides whether
            // the ticket closes, stays running (a new worker round is in
            // flight) or waits on a delivery gate (review / merge / CI).
            crate::bot::binder::sync_live(deps, &ticket.id, "delivery", "delivery-event");
            action = if closes {
                "Issue 已按完成策略关闭".into()
            } else if auto_retry {
                "worker 仍在运行，未重复派单".into()
            } else {
                "已记录交付状态".into()
            };
        }
    } else if anomaly {
        action = "Issue 已关闭，引擎不会重开；可用 bot_ticket_steer 恢复该 Issue，或新开修复 Issue".into();
    } else {
        action = "已记录交付状态".into();
    }
    deps.bot.notify();
    crate::bot::reporter::report_delivery_event(deps, &ticket, event, &action);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use nia_bot::NewTicket;
    use nia_proto::bot::{Bot, BotPolicy, CheckoutMode, ProjectBinding, TicketResult};
    use nia_proto::HarnessId;

    fn store() -> BotStore {
        BotStore::open_in_memory().unwrap()
    }

    fn seed(store: &BotStore, policy: TicketCompletionPolicy) -> String {
        let now = Utc::now();
        let bot = Bot {
            id: "bot_1".into(),
            name: "Desk".into(),
            folder: "desk".into(),
            harness: HarnessId::Mock,
            model: None,
            home_chat_id: None,
            policy: BotPolicy::default(),
            projects: vec![ProjectBinding {
                space_id: "space_1".into(),
                alias: "nia".into(),
                base_branch: "main".into(),
                checkout: CheckoutMode::Worktree,
                instructions: String::new(),
            }],
            paused: false,
            avatar: None,
            device_id: None,
            created_at: now,
            updated_at: now,
        };
        store.upsert_bot(&bot).unwrap();
        let ticket = store
            .create_ticket(&NewTicket {
                bot_id: "bot_1".into(),
                title: "fix".into(),
                branch_slug: String::new(),
                brief: "b".into(),
                done_means: "tests pass".into(),
                request: "r".into(),
                project: bot.projects[0].clone(),
                requester: None,
                completion_policy: policy,
            })
            .unwrap();
        store
            .set_ticket_status(&ticket.id, TicketStatus::Running, None, "worker")
            .unwrap();
        store
            .record_result(
                &ticket.id,
                &TicketResult {
                    summary: "done".into(),
                    pull_request: Some("https://github.com/blankPen/Nia/pull/1".into()),
                    ..Default::default()
                },
                "worker",
            )
            .unwrap();
        ticket.id
    }

    fn delivery(store: &BotStore, ticket_id: &str, merged: bool, ci_passed: bool) {
        store
            .upsert_delivery(&nia_bot::DeliveryRecord {
                ticket_id: ticket_id.to_owned(),
                stage: if merged {
                    nia_bot::DeliveryStage::Completed
                } else {
                    nia_bot::DeliveryStage::Monitoring
                },
                pull_request: Some("https://github.com/blankPen/Nia/pull/1".into()),
                ci_passed,
                review_pending: false,
                merged,
                updated_at: Utc::now(),
            })
            .unwrap();
    }

    #[test]
    fn an_open_pr_moves_a_finished_worker_report_ticket_to_review() {
        let store = store();
        let id = seed(&store, TicketCompletionPolicy::WorkerReport);
        let ticket = store.ticket(&id).unwrap().unwrap();
        assert!(reconcile_ticket_status(&store, &ticket, false));
        let ticket = store.ticket(&id).unwrap().unwrap();
        assert_eq!(ticket.status, TicketStatus::Waiting);
        assert_eq!(ticket.need.as_ref().map(|need| need.kind), Some(NeedKind::Review));
        assert!(
            ticket
                .need
                .as_ref()
                .unwrap()
                .note
                .contains("https://github.com/blankPen/Nia/pull/1")
        );
        assert_eq!(store.inbox_items().unwrap().len(), 1);
        // Reconciling again is a no-op.
        assert!(!reconcile_ticket_status(&store, &ticket, false));
    }

    #[test]
    fn a_merged_pr_closes_a_waiting_worker_report_ticket() {
        let store = store();
        let id = seed(&store, TicketCompletionPolicy::WorkerReport);
        let ticket = store.ticket(&id).unwrap().unwrap();
        reconcile_ticket_status(&store, &ticket, false);
        delivery(&store, &id, true, true);
        let ticket = store.ticket(&id).unwrap().unwrap();
        assert_eq!(ticket.status, TicketStatus::Waiting);
        assert!(reconcile_ticket_status(&store, &ticket, false));
        let ticket = store.ticket(&id).unwrap().unwrap();
        assert_eq!(ticket.status, TicketStatus::Done);
        assert!(ticket.need.is_none());
        assert!(store.inbox_items().unwrap().is_empty());
        assert!(ticket.result.as_ref().is_some_and(|result| result.merged));
    }

    #[test]
    fn a_legacy_running_ticket_closes_once_its_delivery_is_merged() {
        let store = store();
        let id = seed(&store, TicketCompletionPolicy::WorkerReport);
        delivery(&store, &id, true, true);
        let ticket = store.ticket(&id).unwrap().unwrap();
        assert!(reconcile_ticket_status(&store, &ticket, false));
        assert_eq!(
            store.ticket(&id).unwrap().unwrap().status,
            TicketStatus::Done
        );
    }

    #[test]
    fn pull_request_merged_waits_on_review_when_ci_has_not_passed() {
        let store = store();
        let id = seed(&store, TicketCompletionPolicy::PullRequestMerged);
        delivery(&store, &id, true, false);
        let ticket = store.ticket(&id).unwrap().unwrap();
        assert!(reconcile_ticket_status(&store, &ticket, false));
        let ticket = store.ticket(&id).unwrap().unwrap();
        assert_eq!(ticket.status, TicketStatus::Waiting);
        assert!(ticket.need.as_ref().unwrap().note.contains("已合并"));
        // CI passing closes it on the next pass.
        delivery(&store, &id, true, true);
        assert!(reconcile_ticket_status(&store, &ticket, false));
        assert_eq!(
            store.ticket(&id).unwrap().unwrap().status,
            TicketStatus::Done
        );
    }

    #[test]
    fn human_review_tickets_are_never_auto_closed_by_a_merge() {
        let store = store();
        let id = seed(&store, TicketCompletionPolicy::HumanReview);
        delivery(&store, &id, true, true);
        let ticket = store.ticket(&id).unwrap().unwrap();
        assert!(reconcile_ticket_status(&store, &ticket, false));
        let ticket = store.ticket(&id).unwrap().unwrap();
        assert_eq!(ticket.status, TicketStatus::Waiting);
        assert_eq!(ticket.need.as_ref().map(|need| need.kind), Some(NeedKind::Review));
    }

    fn git(repo: &std::path::Path, args: &[&str]) -> String {
        let output = std::process::Command::new("git")
            .current_dir(repo)
            .args(args)
            .env("GIT_AUTHOR_NAME", "Nia")
            .env("GIT_AUTHOR_EMAIL", "nia@example.com")
            .env("GIT_COMMITTER_NAME", "Nia")
            .env("GIT_COMMITTER_EMAIL", "nia@example.com")
            .output()
            .expect("git runs");
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    #[test]
    fn a_cleaned_worktree_falls_back_to_the_project_checkout() {
        let space = tempfile::tempdir().unwrap();
        let space_path = space.path().to_string_lossy().into_owned();
        let gone = space.path().join("removed-worktree");
        let gone_path = gone.to_string_lossy().into_owned();
        assert_eq!(
            repo_root(Some(&gone_path), Some(&space_path)).as_deref(),
            Some(space_path.as_str())
        );
        // The worktree wins while it still exists.
        assert_eq!(
            repo_root(Some(&space_path), Some(&gone_path)).as_deref(),
            Some(space_path.as_str())
        );
        assert_eq!(repo_root(Some(&gone_path), None), None);
    }

    #[test]
    fn pull_request_numbers_are_read_from_provider_urls() {
        assert_eq!(
            pull_request_number("https://github.com/blankPen/Nia/pull/176"),
            Some(176)
        );
        assert_eq!(
            pull_request_number("https://gitlab.com/group/proj/-/merge_requests/42?x=1"),
            Some(42)
        );
        assert_eq!(pull_request_number("https://github.com/a/b/issues/3"), None);
    }

    #[test]
    fn a_waiting_review_ticket_closes_when_local_git_proves_the_pr_merged() {
        let repo = tempfile::tempdir().unwrap();
        git(repo.path(), &["init", "-q", "-b", "main"]);
        std::fs::write(repo.path().join("README.md"), "base\n").unwrap();
        git(repo.path(), &["add", "."]);
        git(repo.path(), &["commit", "-q", "-m", "base"]);
        let base = git(repo.path(), &["rev-parse", "HEAD"]);
        git(repo.path(), &["checkout", "-q", "-b", "nia/NIA-1-fix"]);
        std::fs::write(repo.path().join("README.md"), "fixed\n").unwrap();
        git(repo.path(), &["commit", "-q", "-am", "fix"]);
        git(repo.path(), &["checkout", "-q", "main"]);
        git(
            repo.path(),
            &[
                "merge",
                "-q",
                "--no-ff",
                "nia/NIA-1-fix",
                "-m",
                "Merge pull request #7 from acme/nia/NIA-1-fix",
            ],
        );
        // The remote-tracking base has the merge while the local `main`
        // checkout branch is still behind, as on a machine that never pulled.
        git(repo.path(), &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        git(repo.path(), &["update-ref", "refs/heads/main", &base]);

        let store = store();
        let id = seed(&store, TicketCompletionPolicy::WorkerReport);
        store
            .set_ticket_dispatch(
                &id,
                "",
                Some(&nia_proto::bot::WorktreeRef {
                    path: repo.path().to_string_lossy().into_owned(),
                    branch: "nia/NIA-1-fix".into(),
                }),
                0,
            )
            .unwrap();
        // Worker finished with an open PR: the ticket waits for review and
        // the delivery record still says unmerged.
        let ticket = store.ticket(&id).unwrap().unwrap();
        assert!(reconcile_ticket_status(&store, &ticket, false));
        let ticket = store.ticket(&id).unwrap().unwrap();
        assert_eq!(ticket.status, TicketStatus::Waiting);
        assert_eq!(ticket.need.as_ref().map(|need| need.kind), Some(NeedKind::Review));
        assert!(ticket.need.as_ref().unwrap().note.contains("等待审核合入"));

        let root = repo.path().to_string_lossy().into_owned();
        assert!(pr_merged_locally(&root, "main", Some("nia/NIA-1-fix"), 7));
        let ticket = store.ticket(&id).unwrap().unwrap();
        assert!(reconcile_ticket(&store, &ticket, true, false));
        let ticket = store.ticket(&id).unwrap().unwrap();
        assert_eq!(ticket.status, TicketStatus::Done);
        assert!(ticket.need.is_none());
        assert!(ticket.result.as_ref().unwrap().merged);
        assert!(store.inbox_items().unwrap().is_empty());
        let record = store.delivery_record(&id).unwrap().unwrap();
        assert!(record.merged);
        assert_eq!(record.stage, nia_bot::DeliveryStage::Completed);
    }

    #[test]
    fn an_unmerged_branch_is_not_closed_by_an_unrelated_mention_of_the_number() {
        let repo = tempfile::tempdir().unwrap();
        git(repo.path(), &["init", "-q", "-b", "main"]);
        std::fs::write(repo.path().join("README.md"), "base\n").unwrap();
        git(repo.path(), &["add", "."]);
        git(repo.path(), &["commit", "-q", "-m", "base"]);
        git(repo.path(), &["checkout", "-q", "-b", "nia/NIA-1-fix"]);
        std::fs::write(repo.path().join("README.md"), "fixed\n").unwrap();
        git(repo.path(), &["commit", "-q", "-am", "fix"]);
        git(repo.path(), &["checkout", "-q", "main"]);
        std::fs::write(repo.path().join("notes.md"), "notes\n").unwrap();
        git(repo.path(), &["add", "."]);
        git(repo.path(), &["commit", "-q", "-m", "chore: unrelated change (#7)"]);
        let root = repo.path().to_string_lossy().into_owned();
        // The main branch mentions (#7), but the ticket branch is not merged
        // into it, so the PR is not proven merged.
        assert!(!pr_merged_locally(&root, "main", Some("nia/NIA-1-fix"), 7));
        // And a different pull request number is not matched by `#7`.
        assert!(!pr_merged_locally(&root, "main", Some("nia/NIA-1-fix"), 70));
    }

    #[test]
    fn an_active_worker_session_keeps_the_ticket_out_of_auto_waiting() {
        let store = store();
        let id = seed(&store, TicketCompletionPolicy::WorkerReport);
        let ticket = store.ticket(&id).unwrap().unwrap();
        assert_eq!(ticket.status, TicketStatus::Running);
        // No live dispatch lease, but the worker session is still working
        // (e.g. after an engine restart): reconcile must not force waiting.
        assert!(!reconcile_ticket_status(&store, &ticket, true));
        let ticket = store.ticket(&id).unwrap().unwrap();
        assert_eq!(ticket.status, TicketStatus::Running);
        assert!(ticket.need.is_none());
        // Once the session is idle the open PR moves it to review.
        assert!(reconcile_ticket_status(&store, &ticket, false));
        let ticket = store.ticket(&id).unwrap().unwrap();
        assert_eq!(ticket.status, TicketStatus::Waiting);
        assert_eq!(ticket.need.as_ref().map(|need| need.kind), Some(NeedKind::Review));
    }

    #[test]
    fn a_waiting_review_ticket_keeps_the_worker_completion_note_while_the_pr_is_open() {
        let store = store();
        let id = seed(&store, TicketCompletionPolicy::PullRequestMerged);
        let ticket = store.ticket(&id).unwrap().unwrap();
        assert!(reconcile_ticket_status(&store, &ticket, false));
        let completion = nia_bot::state::review_need("worker 已完成，等待审核或合并");
        let ticket = store
            .update_waiting_need(&id, completion.clone(), "binder")
            .unwrap();
        assert_eq!(ticket.need.as_ref(), Some(&completion));
        // Still unmerged: a patrol must not overwrite the worker's receipt.
        assert!(!reconcile_ticket_status(&store, &ticket, false));
        let ticket = store.ticket(&id).unwrap().unwrap();
        assert_eq!(ticket.need.as_ref(), Some(&completion));
        // Once merged (CI still pending) the note is updated to say so.
        delivery(&store, &id, true, false);
        assert!(reconcile_ticket_status(&store, &ticket, false));
        let ticket = store.ticket(&id).unwrap().unwrap();
        assert_eq!(ticket.status, TicketStatus::Waiting);
        assert!(ticket.need.as_ref().unwrap().note.contains("已合并"));
    }

    #[test]
    fn a_merged_pr_that_must_wait_for_ci_says_so_in_its_need() {
        let store = store();
        let id = seed(&store, TicketCompletionPolicy::PullRequestMerged);
        let ticket = store.ticket(&id).unwrap().unwrap();
        assert!(reconcile_ticket_status(&store, &ticket, false));
        let waiting = store.ticket(&id).unwrap().unwrap();
        assert_eq!(waiting.status, TicketStatus::Waiting);
        assert!(waiting.need.as_ref().unwrap().note.contains("等待审核合入"));
        delivery(&store, &id, true, false);
        let ticket = store.ticket(&id).unwrap().unwrap();
        assert!(reconcile_ticket_status(&store, &ticket, false));
        let ticket = store.ticket(&id).unwrap().unwrap();
        assert_eq!(ticket.status, TicketStatus::Waiting);
        assert!(ticket.need.as_ref().unwrap().note.contains("已合并"), "{:?}", ticket.need);
    }
}
