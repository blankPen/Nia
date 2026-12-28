//! Centralised background tracker for pull-request delivery state.
//!
//! One task watches every open ticket that has (or is about to open) a pull
//! request. Instead of spawning one provider stream per ticket, due tickets
//! are grouped into a single batched GitHub GraphQL request per round, with
//! per-ticket cadence (hot while a review is waiting, slower once idle) and
//! exponential backoff plus a circuit breaker when GitHub is unavailable.
//! Every provider answer becomes a [`PrObservation`], whose events are
//! claimed idempotently in the delivery ledger before mutating the ticket.

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::time::Duration;

use chrono::{Duration as ChronoDuration, Utc};
use nia_bot::{DeliveryEvent, DeliveryRecord, PrTrackingRecord};
use nia_proto::bot::{NeedKind, Ticket, TicketStatus};
use nia_proto::{
    ChangeRequestMergeability, ChangeRequestReviewDecision, ChangeRequestState,
};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::source_control::{
    ChangeRequestError, ChangeRequestResolver, GitHubCli, PrLookup, PrSnapshot,
    PrSnapshotRequest,
};

use super::BotDeps;

/// A review-waiting ticket is polled every 30 s for the first five minutes,
/// then every 2 min, and every 5 min after half an hour without change.
const HOT_REVIEW_INTERVAL: Duration = Duration::from_secs(30);
const WARM_INTERVAL: Duration = Duration::from_secs(2 * 60);
const IDLE_INTERVAL: Duration = Duration::from_secs(5 * 60);
const RUNNING_INTERVAL: Duration = Duration::from_secs(60);
/// A running worker's branch may not have a PR yet; discovering it is local
/// git plus the same batch, so check slightly less often.
const BRANCH_DISCOVERY_INTERVAL: Duration = Duration::from_secs(45);
const HOT_WINDOW: Duration = Duration::from_secs(5 * 60);
const IDLE_WINDOW: Duration = Duration::from_secs(30 * 60);
/// How long a checkout's remote/branch is remembered before re-inspecting.
const DISCOVERY_TTL: Duration = Duration::from_secs(5 * 60);
/// Upper bound on how long the task sleeps while no ticket is due, so a
/// newly opened ticket is picked up promptly.
const MAX_SLEEP: Duration = Duration::from_secs(10);

/// Provider-neutral observation of one pull request, shared by the polling
/// tracker and (later) webhook ingestion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrObservation {
    pub ticket_id: String,
    pub provider: String,
    pub pull_request: String,
    pub state: ChangeRequestState,
    pub head_sha: String,
    pub review_decision: ChangeRequestReviewDecision,
    pub mergeable: ChangeRequestMergeability,
    pub ci: nia_proto::change_request_assessment::CiState,
    pub observed_at: chrono::DateTime<Utc>,
}

impl PrObservation {
    pub fn from_snapshot(ticket_id: &str, snapshot: &PrSnapshot, observed_at: chrono::DateTime<Utc>) -> Self {
        Self {
            ticket_id: ticket_id.to_owned(),
            provider: "github".into(),
            pull_request: snapshot.url.clone(),
            state: snapshot.state,
            head_sha: snapshot.head_sha.clone(),
            review_decision: snapshot.review_decision,
            mergeable: snapshot.mergeable,
            ci: snapshot.ci,
            observed_at,
        }
    }

    /// Facts that, when changed, make the observation "new" for cadence
    /// degradation purposes.
    pub fn signature(&self) -> String {
        format!(
            "{:?}|{}|{:?}|{:?}|{:?}",
            self.state, self.head_sha, self.review_decision, self.mergeable, self.ci
        )
    }
}

/// Failure backoff: 30 s, 1 min, 5 min, 15 min, then 1 h (the circuit
/// breaker: at most one request per hour while GitHub stays broken).
pub(crate) fn failure_backoff(failures: u32) -> Duration {
    match failures {
        0 | 1 => Duration::from_secs(30),
        2 => Duration::from_secs(60),
        3 => Duration::from_secs(5 * 60),
        4 => Duration::from_secs(15 * 60),
        _ => Duration::from_secs(60 * 60),
    }
}

/// How long until this ticket's next provider check.
pub(crate) fn poll_interval(
    status: TicketStatus,
    waiting_review: bool,
    has_pr: bool,
    unchanged: Duration,
) -> Duration {
    if !has_pr {
        return if status == TicketStatus::Running {
            BRANCH_DISCOVERY_INTERVAL
        } else if unchanged < IDLE_WINDOW {
            WARM_INTERVAL
        } else {
            IDLE_INTERVAL
        };
    }
    if status == TicketStatus::Waiting && waiting_review {
        if unchanged < HOT_WINDOW {
            HOT_REVIEW_INTERVAL
        } else if unchanged < IDLE_WINDOW {
            WARM_INTERVAL
        } else {
            IDLE_INTERVAL
        }
    } else if status == TicketStatus::Running {
        RUNNING_INTERVAL
    } else if unchanged < IDLE_WINDOW {
        WARM_INTERVAL
    } else {
        IDLE_INTERVAL
    }
}

/// Parse a GitHub pull-request URL into `(owner, repo, number)`.
pub(crate) fn parse_github_pr_url(url: &str) -> Option<(String, String, u64)> {
    let trimmed = url.trim();
    let after_scheme = trimmed
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(trimmed);
    let without_suffix = after_scheme.split(['?', '#']).next()?;
    let (authority, path) = without_suffix.split_once('/')?;
    if !authority.eq_ignore_ascii_case("github.com")
        && !authority.eq_ignore_ascii_case("www.github.com")
    {
        return None;
    }
    let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    if parts.len() < 4 || parts[2] != "pull" {
        return None;
    }
    let number = parts[3].parse::<u64>().ok().filter(|number| *number > 0)?;
    Some((parts[0].to_owned(), parts[1].to_owned(), number))
}

fn make_event(
    event: &PrObservation,
    kind: &str,
    summary: &str,
    pull_request: Option<String>,
) -> DeliveryEvent {
    let source = Some(event.provider.clone());
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    (kind, summary, &pull_request, &source, &event.head_sha).hash(&mut hasher);
    DeliveryEvent {
        event_id: format!("provider:{}:{:016x}", event.ticket_id, hasher.finish()),
        ticket_id: event.ticket_id.clone(),
        kind: kind.to_owned(),
        summary: summary.to_owned(),
        pull_request,
        source,
        received_at: event.observed_at,
    }
}

/// Turn one provider observation into the delivery events it implies. Event
/// ids are deterministic per `(ticket, fact, head commit)`, so repeated polls
/// of the same state are claimed once, while a new commit can re-report a
/// check or review fact.
pub fn delivery_events_from_observation(
    previous: Option<DeliveryRecord>,
    observation: &PrObservation,
) -> Vec<DeliveryEvent> {
    let pull_request = Some(observation.pull_request.clone());
    let mut events = Vec::new();
    match observation.state {
        ChangeRequestState::Merged => {
            if observation.ci == nia_proto::change_request_assessment::CiState::Passed {
                events.push(make_event(
                    observation,
                    "ci_passed",
                    "PR CI 已通过",
                    pull_request.clone(),
                ));
            }
            if observation.review_decision == ChangeRequestReviewDecision::Approved {
                events.push(make_event(
                    observation,
                    "review_approved",
                    "PR review 已通过",
                    pull_request.clone(),
                ));
            }
            events.push(make_event(observation, "pr_merged", "PR 已合并", pull_request));
        }
        ChangeRequestState::Closed => {
            events.push(make_event(
                observation,
                "pr_closed",
                "PR 已关闭但未合并",
                pull_request,
            ));
        }
        ChangeRequestState::Open => {
            if previous
                .as_ref()
                .and_then(|record| record.pull_request.as_ref())
                .is_none()
            {
                events.push(make_event(
                    observation,
                    "pr_created",
                    "PR 已创建",
                    pull_request.clone(),
                ));
            }
            if observation.mergeable == ChangeRequestMergeability::Conflicting {
                events.push(make_event(
                    observation,
                    "conflict",
                    "PR 存在合并冲突",
                    pull_request.clone(),
                ));
            }
            match observation.review_decision {
                ChangeRequestReviewDecision::ChangesRequested => events.push(make_event(
                    observation,
                    "review_changes_requested",
                    "PR 有 review 修改意见",
                    pull_request.clone(),
                )),
                ChangeRequestReviewDecision::Approved => events.push(make_event(
                    observation,
                    "review_approved",
                    "PR review 已通过",
                    pull_request.clone(),
                )),
                _ => {}
            }
            match observation.ci {
                nia_proto::change_request_assessment::CiState::Failed => events.push(make_event(
                    observation,
                    "ci_failed",
                    "PR CI 失败",
                    pull_request.clone(),
                )),
                nia_proto::change_request_assessment::CiState::Passed => events.push(make_event(
                    observation,
                    "ci_passed",
                    "PR CI 已通过",
                    pull_request,
                )),
                _ => {}
            }
        }
    }
    events
}

#[derive(Debug, Clone)]
struct Discovery {
    worktree: String,
    owner: String,
    repo: String,
    branch: String,
}

struct TrackState {
    next_due: Instant,
    failures: u32,
    unchanged_since: Instant,
    last_signature: Option<String>,
    last_error: Option<ChangeRequestError>,
    discovery: Option<Discovery>,
    discovery_checked_at: Option<Instant>,
}

impl TrackState {
    fn new(now: Instant) -> Self {
        Self {
            next_due: now,
            failures: 0,
            unchanged_since: now,
            last_signature: None,
            last_error: None,
            discovery: None,
            discovery_checked_at: None,
        }
    }
}

struct DueItem {
    ticket: Ticket,
    owner: String,
    repo: String,
    lookup: PrLookup,
    has_pr_url: bool,
}

fn review_wait(ticket: &Ticket) -> bool {
    ticket.status == TicketStatus::Waiting
        && ticket
            .need
            .as_ref()
            .is_some_and(|need| need.kind == NeedKind::Review)
}

fn track_record(
    ticket_id: &str,
    snapshot: Option<&PrSnapshot>,
    error: Option<ChangeRequestError>,
    failures: u32,
    now_utc: chrono::DateTime<Utc>,
    next_check_at: chrono::DateTime<Utc>,
) -> PrTrackingRecord {
    let state = snapshot.map(|snapshot| match snapshot.state {
        ChangeRequestState::Open => "open",
        ChangeRequestState::Closed => "closed",
        ChangeRequestState::Merged => "merged",
    });
    PrTrackingRecord {
        ticket_id: ticket_id.to_owned(),
        pull_request: snapshot.map(|snapshot| snapshot.url.clone()),
        head_sha: snapshot.map(|snapshot| snapshot.head_sha.clone()),
        state: state.map(str::to_owned),
        last_error: error.map(|error| error.to_string()),
        failures,
        last_checked_at: now_utc,
        next_check_at,
    }
}

/// The tracker loop. Runs until `cancel` fires, which happens with the
/// supervisor's shutdown; nothing keeps holding `deps` afterwards.
pub async fn run(deps: BotDeps, cancel: CancellationToken) {
    let github = GitHubCli::new();
    let resolver = ChangeRequestResolver::new();
    let mut states: HashMap<String, TrackState> = HashMap::new();
    let mut last_global_error: Option<ChangeRequestError> = None;

    loop {
        if cancel.is_cancelled() {
            break;
        }
        let now = Instant::now();
        let store = deps.bot.store();
        let tickets = match store.all_tickets() {
            Ok(tickets) => tickets,
            Err(error) => {
                tracing::warn!(target: "nia::bot", %error, "PR tracker cannot read tickets");
                if sleep_or_cancel(&cancel, Duration::from_secs(30)).await {
                    break;
                }
                continue;
            }
        };
        let open_ids: HashSet<&str> = tickets
            .iter()
            .filter(|ticket| !ticket.status.is_closed())
            .map(|ticket| ticket.id.as_str())
            .collect();
        states.retain(|id, _| open_ids.contains(id.as_str()));

        let mut due: Vec<DueItem> = Vec::new();
        for ticket in tickets.iter().filter(|ticket| !ticket.status.is_closed()) {
            let is_due = {
                let state = states
                    .entry(ticket.id.clone())
                    .or_insert_with(|| TrackState::new(now));
                state.next_due <= now
            };
            if !is_due {
                continue;
            }
            let pr_url = ticket
                .result
                .as_ref()
                .and_then(|result| result.pull_request.clone())
                .or_else(|| {
                    store
                        .delivery_record(&ticket.id)
                        .ok()
                        .flatten()
                        .and_then(|record| record.pull_request)
                });
            if let Some((owner, repo, number)) = pr_url.as_deref().and_then(parse_github_pr_url) {
                due.push(DueItem {
                    ticket: ticket.clone(),
                    owner,
                    repo,
                    lookup: PrLookup::Number(number),
                    has_pr_url: true,
                });
                continue;
            }
            if pr_url.is_some() {
                // A non-GitHub provider: local Git reconciliation covers it.
                let state = states.get_mut(&ticket.id).expect("state exists");
                state.next_due = now + IDLE_INTERVAL;
                continue;
            }
            let need_inspect = states.get(&ticket.id).is_some_and(|state| {
                state
                    .discovery_checked_at
                    .is_none_or(|at| now.duration_since(at) >= DISCOVERY_TTL)
            });
            if need_inspect {
                let mut found = None;
                if let Some(worktree) = ticket.worktree.as_ref()
                    && !worktree.path.trim().is_empty()
                {
                    if let Ok(source) = resolver.inspect_checkout(Path::new(&worktree.path)).await
                        && source.branch.host.as_deref() == Some("github.com")
                        && let (Some(owner), Some(repo)) = (
                            source.branch.owner.filter(|v| !v.is_empty()),
                            source.branch.repository.filter(|v| !v.is_empty()),
                        )
                    {
                        let branch = if worktree.branch.trim().is_empty() {
                            source.branch.local_branch
                        } else {
                            worktree.branch.clone()
                        };
                        found = Some(Discovery {
                            worktree: worktree.path.clone(),
                            owner,
                            repo,
                            branch,
                        });
                    }
                }
                let state = states.get_mut(&ticket.id).expect("state exists");
                state.discovery = found;
                state.discovery_checked_at = Some(now);
            }
            let discovery = states.get(&ticket.id).and_then(|state| {
                state.discovery.as_ref().filter(|discovery| {
                    ticket
                        .worktree
                        .as_ref()
                        .is_some_and(|worktree| worktree.path == discovery.worktree)
                })
            });
            if let Some(discovery) = discovery {
                due.push(DueItem {
                    ticket: ticket.clone(),
                    owner: discovery.owner.clone(),
                    repo: discovery.repo.clone(),
                    lookup: PrLookup::Branch(discovery.branch.clone()),
                    has_pr_url: false,
                });
            } else {
                let state = states.get_mut(&ticket.id).expect("state exists");
                state.next_due = now + WARM_INTERVAL;
            }
        }

        if due.is_empty() {
            let sleep_for = states
                .values()
                .map(|state| state.next_due.saturating_duration_since(now))
                .min()
                .unwrap_or(MAX_SLEEP)
                .min(MAX_SLEEP)
                .max(Duration::from_secs(1));
            if sleep_or_cancel(&cancel, sleep_for).await {
                break;
            }
            continue;
        }

        let requests: Vec<PrSnapshotRequest> = due
            .iter()
            .map(|item| PrSnapshotRequest {
                key: item.ticket.id.clone(),
                owner: item.owner.clone(),
                repo: item.repo.clone(),
                lookup: item.lookup.clone(),
            })
            .collect();
        let result = tokio::select! {
            _ = cancel.cancelled() => break,
            result = github.batch_pr_snapshots(&requests) => result,
        };
        let observed_at = Utc::now();
        let now = Instant::now();

        match result {
            Ok(snapshots) => {
                if last_global_error.take().is_some() {
                    tracing::info!(target: "nia::bot", "GitHub PR tracker recovered");
                }
                for item in due {
                    let Some(snapshot) = snapshots.get(&item.ticket.id) else {
                        let state = states
                            .get_mut(&item.ticket.id)
                            .expect("state exists for due ticket");
                        state.failures = 0;
                        state.last_error = None;
                        let interval = if item.has_pr_url {
                            WARM_INTERVAL
                        } else if item.ticket.status == TicketStatus::Running {
                            BRANCH_DISCOVERY_INTERVAL
                        } else {
                            WARM_INTERVAL
                        };
                        state.next_due = now + interval;
                        let next_utc = observed_at
                            + ChronoDuration::from_std(interval).unwrap_or_else(|_| ChronoDuration::seconds(60));
                        let _ = store.upsert_pr_tracking(&track_record(
                            &item.ticket.id,
                            None,
                            None,
                            0,
                            observed_at,
                            next_utc,
                        ));
                        continue;
                    };
                    let observation =
                        PrObservation::from_snapshot(&item.ticket.id, snapshot, observed_at);
                    let previous = store.delivery_record(&item.ticket.id).ok().flatten();
                    for event in delivery_events_from_observation(previous, &observation) {
                        if let Err(error) = super::reconcile::apply_delivery_event(&deps, &event) {
                            tracing::warn!(
                                target: "nia::bot",
                                ticket = %item.ticket.id,
                                %error,
                                "PR tracker event failed"
                            );
                        }
                    }
                    let fresh = store
                        .ticket(&item.ticket.id)
                        .ok()
                        .flatten()
                        .unwrap_or_else(|| item.ticket.clone());
                    let state = states
                        .get_mut(&item.ticket.id)
                        .expect("state exists for due ticket");
                    state.failures = 0;
                    state.last_error = None;
                    let signature = observation.signature();
                    if state.last_signature.as_deref() != Some(signature.as_str()) {
                        state.last_signature = Some(signature);
                        state.unchanged_since = now;
                    }
                    let unchanged = now.saturating_duration_since(state.unchanged_since);
                    let interval = poll_interval(
                        fresh.status,
                        review_wait(&fresh),
                        true,
                        unchanged,
                    );
                    state.next_due = now + interval;
                    let next_utc = observed_at
                        + ChronoDuration::from_std(interval).unwrap_or_else(|_| ChronoDuration::seconds(60));
                    let _ = store.upsert_pr_tracking(&track_record(
                        &fresh.id,
                        Some(snapshot),
                        None,
                        0,
                        observed_at,
                        next_utc,
                    ));
                }
            }
            Err(error) => {
                if last_global_error != Some(error) {
                    tracing::warn!(
                        target: "nia::bot",
                        %error,
                        "GitHub PR tracker request failed; backing off"
                    );
                }
                last_global_error = Some(error);
                for item in due {
                    let state = states
                        .get_mut(&item.ticket.id)
                        .expect("state exists for due ticket");
                    state.failures = state.failures.saturating_add(1);
                    let backoff = failure_backoff(state.failures);
                    if state.last_error != Some(error) {
                        let _ = store.append_event(&nia_proto::bot::TicketEvent {
                            id: 0,
                            ticket_id: item.ticket.id.clone(),
                            at: observed_at,
                            kind: "delivery".into(),
                            actor: "delivery".into(),
                            data: serde_json::json!({
                                "event": "delivery_error",
                                "error": error.to_string(),
                            }),
                        });
                    }
                    state.last_error = Some(error);
                    state.next_due = now + backoff;
                    let next_utc = observed_at
                        + ChronoDuration::from_std(backoff).unwrap_or_else(|_| ChronoDuration::seconds(60));
                    let _ = store.upsert_pr_tracking(&track_record(
                        &item.ticket.id,
                        None,
                        Some(error),
                        state.failures,
                        observed_at,
                        next_utc,
                    ));
                }
            }
        }
    }
}

/// Sleep unless cancelled; returns true when cancelled.
async fn sleep_or_cancel(cancel: &CancellationToken, duration: Duration) -> bool {
    tokio::select! {
        _ = cancel.cancelled() => true,
        _ = tokio::time::sleep(duration) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nia_bot::BotStore;
    use nia_proto::change_request_assessment::CiState;

    fn observation(state: ChangeRequestState, head: &str) -> PrObservation {
        PrObservation {
            ticket_id: "NIA-1".into(),
            provider: "github".into(),
            pull_request: "https://github.com/example/repo/pull/7".into(),
            state,
            head_sha: head.into(),
            review_decision: ChangeRequestReviewDecision::Unknown,
            mergeable: ChangeRequestMergeability::Unknown,
            ci: CiState::Unknown,
            observed_at: Utc::now(),
        }
    }

    fn previous() -> Option<DeliveryRecord> {
        None
    }

    #[test]
    fn github_pr_urls_are_parsed_only_for_pr_paths() {
        assert_eq!(
            parse_github_pr_url("https://github.com/blankPen/Nia/pull/176"),
            Some(("blankPen".into(), "Nia".into(), 176))
        );
        assert_eq!(
            parse_github_pr_url("https://github.com/blankPen/Nia/pull/176/files"),
            Some(("blankPen".into(), "Nia".into(), 176))
        );
        assert_eq!(parse_github_pr_url("https://gitlab.com/a/b/-/merge_requests/3"), None);
        assert_eq!(parse_github_pr_url("https://github.com/a/b/issues/3"), None);
    }

    #[test]
    fn provider_observation_becomes_stable_idempotent_delivery_events() {
        let mut obs = observation(ChangeRequestState::Open, "abc123");
        obs.review_decision = ChangeRequestReviewDecision::ChangesRequested;
        let events = delivery_events_from_observation(previous(), &obs);
        let kinds: Vec<&str> = events.iter().map(|event| event.kind.as_str()).collect();
        assert_eq!(kinds, vec!["pr_created", "review_changes_requested"]);
        let again = delivery_events_from_observation(previous(), &obs);
        assert_eq!(events, again);
        // A new head commit can re-report a check fact with a fresh event id.
        obs.head_sha = "def456".into();
        let after_push = delivery_events_from_observation(previous(), &obs);
        let review = after_push
            .iter()
            .find(|event| event.kind == "review_changes_requested")
            .unwrap();
        let old_review = events
            .iter()
            .find(|event| event.kind == "review_changes_requested")
            .unwrap();
        assert_ne!(review.event_id, old_review.event_id);
    }

    #[test]
    fn one_open_observation_emits_all_independent_facts() {
        let mut obs = observation(ChangeRequestState::Open, "abc123");
        obs.review_decision = ChangeRequestReviewDecision::Approved;
        obs.ci = CiState::Passed;
        let events = delivery_events_from_observation(previous(), &obs);
        let kinds: Vec<&str> = events.iter().map(|event| event.kind.as_str()).collect();
        assert_eq!(kinds, vec!["pr_created", "review_approved", "ci_passed"]);
    }

    #[test]
    fn a_merged_observation_reports_facts_then_merged() {
        let mut obs = observation(ChangeRequestState::Merged, "abc123");
        obs.review_decision = ChangeRequestReviewDecision::Approved;
        obs.ci = CiState::Passed;
        let events = delivery_events_from_observation(previous(), &obs);
        let kinds: Vec<&str> = events.iter().map(|event| event.kind.as_str()).collect();
        assert_eq!(kinds, vec!["ci_passed", "review_approved", "pr_merged"]);
    }

    #[test]
    fn closed_observation_reports_closed() {
        let events = delivery_events_from_observation(
            Some(DeliveryRecord {
                ticket_id: "NIA-1".into(),
                stage: nia_bot::DeliveryStage::Delivery,
                pull_request: Some("https://github.com/example/repo/pull/7".into()),
                ci_passed: false,
                review_pending: false,
                merged: false,
                updated_at: Utc::now(),
            }),
            &observation(ChangeRequestState::Closed, "abc123"),
        );
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, "pr_closed");
    }

    #[test]
    fn backoff_grows_and_caps_at_one_hour() {
        let seconds: Vec<u64> = (1..=7).map(|n| failure_backoff(n).as_secs()).collect();
        assert_eq!(seconds, vec![30, 60, 300, 900, 3600, 3600, 3600]);
    }

    #[test]
    fn waiting_review_is_hot_then_degrades_with_idle_time() {
        assert_eq!(
            poll_interval(TicketStatus::Waiting, true, true, Duration::from_secs(10)),
            HOT_REVIEW_INTERVAL
        );
        assert_eq!(
            poll_interval(TicketStatus::Waiting, true, true, Duration::from_secs(6 * 60)),
            WARM_INTERVAL
        );
        assert_eq!(
            poll_interval(TicketStatus::Waiting, true, true, Duration::from_secs(31 * 60)),
            IDLE_INTERVAL
        );
        assert_eq!(
            poll_interval(TicketStatus::Running, false, true, Duration::from_secs(10)),
            RUNNING_INTERVAL
        );
        assert_eq!(
            poll_interval(TicketStatus::Running, false, false, Duration::from_secs(10)),
            BRANCH_DISCOVERY_INTERVAL
        );
    }

    #[test]
    fn tracker_records_survive_round_trip() {
        let store = BotStore::open_in_memory().unwrap();
        let now = chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        let record = PrTrackingRecord {
            ticket_id: "NIA-1".into(),
            pull_request: Some("https://github.com/example/repo/pull/7".into()),
            head_sha: Some("abc".into()),
            state: Some("open".into()),
            last_error: Some("GitHub request failed".into()),
            failures: 2,
            last_checked_at: now,
            next_check_at: now + ChronoDuration::seconds(60),
        };
        store.upsert_pr_tracking(&record).unwrap();
        let stored = store.pr_tracking("NIA-1").unwrap().unwrap();
        assert_eq!(stored, record);
    }
}
