//! Small, pure follow-up decisions for outcome-driven tickets.
//!
//! Nothing here performs I/O. `decide` reads a ticket, a dated observation
//! and the durable grant, then says whether to wait, verify again, propose a
//! bounded action, ask a person, or hand the remaining question to the
//! read-only triage budget. The watcher owns fetching, claiming and sending.

#![allow(dead_code)]

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use nia_bot::MAX_REPAIR_ATTEMPTS_PER_GOAL;
use nia_proto::bot::{OutcomeAutomation, OutcomeGrant, Ticket};

use crate::source_control::{
    ChangeRequestError, CiClassification, DeliveryObservation, DeliveryReading,
};

pub const PROBE_INITIAL: Duration = Duration::from_secs(30);
pub const PROBE_MAX: Duration = Duration::from_secs(10 * 60);
pub const PROBE_RATE_LIMITED: Duration = Duration::from_secs(15 * 60);

/// How many consecutive retryable probe results (provider failures or an
/// unsettled PR/CI state) a verified ticket tolerates before automatic
/// retrying stops and the wait is handed to a person.
pub const VERIFY_MAX_ATTEMPTS: u32 = 8;
/// Once escalated, the patrol re-checks the same source at this slow cadence
/// so a recovered GitHub or a settled PR can still close the ticket.
pub const VERIFY_PATROL_INTERVAL: Duration = Duration::from_secs(10 * 60);

/// Why a verified probe could not confirm delivery right now, in the words
/// shown on the ticket and in its event stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VerifyHold {
    pub reason: &'static str,
    pub detail: &'static str,
}

/// How one probe result should be treated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerifyDisposition {
    /// Transient: retry with backoff. `rate_limited` selects the longer,
    /// fixed provider cooldown.
    Retry { hold: VerifyHold, rate_limited: bool },
    /// A configuration, credential or binding problem a retry cannot fix;
    /// a person has to act first.
    Human { reason: &'static str, detail: &'static str },
    /// A concrete observation (Ready, Conflict, Blocked, a code failure, a
    /// missing required check...). The follow-up table decides it: complete,
    /// propose a bounded repair, or ask a person. Never auto-retried here.
    Settled,
}

/// Classify a failed GitHub read. Timeouts, request failures, malformed
/// responses and rate limits are transient; a missing `gh`, bad credentials
/// or a worktree bound to another repository need a person.
pub fn classify_verify_failure(error: &ChangeRequestError) -> VerifyDisposition {
    use ChangeRequestError::*;
    match error {
        RateLimited => VerifyDisposition::Retry {
            hold: VerifyHold { reason: "github-rate-limited", detail: "GitHub API 限流，等待冷却后重试" },
            rate_limited: true,
        },
        Timeout => VerifyDisposition::Retry {
            hold: VerifyHold { reason: "github-timeout", detail: "GitHub 请求超时" },
            rate_limited: false,
        },
        CommandFailed => VerifyDisposition::Retry {
            hold: VerifyHold { reason: "github-request-failed", detail: "GitHub API 请求失败" },
            rate_limited: false,
        },
        Decode => VerifyDisposition::Retry {
            hold: VerifyHold { reason: "github-invalid-response", detail: "GitHub 返回了无法解析的响应" },
            rate_limited: false,
        },
        CliUnavailable => VerifyDisposition::Human {
            reason: "gh-unavailable", detail: "本机未安装或无法运行 gh CLI",
        },
        Authentication => VerifyDisposition::Human {
            reason: "gh-unauthenticated", detail: "gh 未登录或凭据失效",
        },
        UnsupportedRepository => VerifyDisposition::Human {
            reason: "repository-unsupported", detail: "该仓库不支持通过 GitHub 核验",
        },
        RepositoryUnavailable => VerifyDisposition::Human {
            reason: "worktree-repository-mismatch", detail: "工作树与 PR 的仓库或分支绑定不一致",
        },
    }
}

/// Classify a successful provider read. Only an explicitly unsettled state
/// (draft PR, mergeability still unknown, CI pending or a stale rollup) is
/// retryable "not updated yet". A missing check, conflict, blocked PR or CI
/// failure is a concrete outcome and goes to the follow-up table.
pub fn classify_verify_reading(reading: &DeliveryReading) -> VerifyDisposition {
    match &reading.observation {
        DeliveryObservation::Waiting(detail) => match reading.ci {
            Some(CiClassification::Passing | CiClassification::Missing
                | CiClassification::CodeFailure | CiClassification::InfrastructureFailure) =>
                VerifyDisposition::Settled,
            _ => VerifyDisposition::Retry {
                hold: VerifyHold { reason: "pr-not-updated", detail },
                rate_limited: false,
            },
        },
        _ => VerifyDisposition::Settled,
    }
}

/// Backoff for the `streak`-th consecutive retryable probe (1-based):
/// 30s doubling up to 10 minutes, or the fixed 15 minute rate-limit cooldown.
pub fn verify_retry_delay(streak: u32, rate_limited: bool) -> Duration {
    if rate_limited {
        PROBE_RATE_LIMITED
    } else {
        PROBE_INITIAL
            .saturating_mul(1u32 << streak.saturating_sub(1).min(8))
            .min(PROBE_MAX)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvidenceSource {
    WorkerReport,
    PullRequest,
    Checks,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Freshness {
    Fresh,
    Stale,
    Unknown,
}

/// A dated observation, explicitly tied to the goal and result revisions it
/// was read for. A reading for an older revision is not evidence about this
/// one: callers must re-read, not "apply anyway" because it arrived later.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Observation {
    pub ticket_id: String,
    pub goal_revision: u64,
    pub control_revision: u64,
    pub result_revision: u64,
    pub source: EvidenceSource,
    pub freshness: Freshness,
    pub observed_at: DateTime<Utc>,
    pub delivery: Option<DeliveryObservation>,
    pub ci: CiClassification,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FollowUpAction {
    RepairConflicts,
    RepairChecks,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FollowUpDecision {
    /// No action is needed (already satisfied, or another path owns it).
    Wait,
    Complete { head: String, base: String },
    /// Read the same source again later; never turns into an action by itself.
    Verify,
    /// Ask the existing action service to propose this bounded action.
    Propose(FollowUpAction),
    /// A person must decide; the reason is safe to display.
    NeedDecision(&'static str),
    /// Not covered by the table: spend at most one read-only triage task.
    Triage(&'static str),
}

fn observation_matches(ticket: &Ticket, observation: &Observation) -> bool {
    !ticket.status.is_closed()
        && !ticket.paused
        && !ticket.archived
        && observation.ticket_id == ticket.id
        && observation.goal_revision == ticket.goal_revision
        && observation.control_revision == ticket.control_revision
        && observation.result_revision == ticket.result_revision
}

/// Check the durable grant against this ticket and the exact action. Absent,
/// expired, mismatched or `Observe` grants all default to "no".
pub fn grant_allows(
    grant: Option<&OutcomeGrant>,
    ticket: &Ticket,
    repository: Option<&str>,
    action: FollowUpAction,
    now: DateTime<Utc>,
) -> bool {
    let Some(grant) = grant else {
        return false;
    };
    if grant.bot_id != ticket.bot_id
        || grant.space_id != ticket.project.space_id
        || grant.base_branch != ticket.project.base_branch
        || grant.expires_at.is_none_or(|expires| expires <= now)
    {
        return false;
    }
    let Some(repository) = repository else {
        return false;
    };
    if !grant.repository.eq_ignore_ascii_case(repository) {
        return false;
    }
    match (grant.mode, action) {
        (OutcomeAutomation::RepairConflicts, FollowUpAction::RepairConflicts) => true,
        (
            OutcomeAutomation::RepairChecks,
            FollowUpAction::RepairChecks,
        ) => true,
        (
            OutcomeAutomation::RepairBlockers,
            FollowUpAction::RepairConflicts | FollowUpAction::RepairChecks,
        ) => true,
        _ => false,
    }
}

/// Merging and publishing are deliberately not representable as a
/// `FollowUpAction`: they need both a separately configured grant and a
/// provider condition guarantee. Either missing means no.
pub fn protected_outcome_permitted(
    separate_grant: bool,
    provider_condition_guarantee: bool,
) -> bool {
    separate_grant && provider_condition_guarantee
}

/// The M5 table, with all inputs supplied. `prior_attempts` is the shared count
/// for the same goal revision across fault classes, head changes and restarts;
/// a new head alone never resets it. No I/O, model call or worker start here.
pub fn decide(
    ticket: &Ticket,
    observation: &Observation,
    prior_attempts: u32,
    grant: Option<&OutcomeGrant>,
    repository: Option<&str>,
    now: DateTime<Utc>,
) -> FollowUpDecision {
    if !observation_matches(ticket, observation) {
        return FollowUpDecision::Wait;
    }
    if observation.freshness != Freshness::Fresh {
        // Last-known is displayable, not actionable; ask for a fresh read.
        return FollowUpDecision::Verify;
    }
    if observation.source == EvidenceSource::WorkerReport {
        // A worker's account is a clue, never independent delivery evidence.
        return FollowUpDecision::Wait;
    }
    if observation.source == EvidenceSource::Checks {
        return match observation.ci {
            CiClassification::Passing => match observation.delivery.as_ref() {
                Some(DeliveryObservation::Ready { head, base }) => {
                    FollowUpDecision::Complete { head: head.clone(), base: base.clone() }
                }
                _ => FollowUpDecision::Verify,
            },
            CiClassification::Pending => FollowUpDecision::Verify,
            CiClassification::StaleRevision => FollowUpDecision::Verify,
            CiClassification::Missing => FollowUpDecision::NeedDecision("项目必需检查缺失或未配置"),
            CiClassification::InfrastructureFailure =>
                FollowUpDecision::NeedDecision("检查被取消、超时或未能启动，请确认实际阻塞原因"),
            CiClassification::CodeFailure => {
                if !grant_allows(grant, ticket, repository, FollowUpAction::RepairChecks, now) {
                    FollowUpDecision::NeedDecision(
                        "当前提交的 CI 失败；该项目未授权自动交回 worker",
                    )
                } else if prior_attempts >= MAX_REPAIR_ATTEMPTS_PER_GOAL {
                    FollowUpDecision::NeedDecision("同一目标版本的自动修复次数已达上限")
                } else {
                    FollowUpDecision::Propose(FollowUpAction::RepairChecks)
                }
            }
            CiClassification::Unknown => FollowUpDecision::Triage("CI 结果无法安全归类"),
        };
    }
    match observation.delivery.as_ref() {
        Some(DeliveryObservation::Ready { .. }) => FollowUpDecision::Verify,
        Some(DeliveryObservation::Conflict { .. }) => {
            if !grant_allows(
                grant,
                ticket,
                repository,
                FollowUpAction::RepairConflicts,
                now,
            ) {
                FollowUpDecision::NeedDecision("PR 有冲突；该项目未授权自动续作")
            } else if prior_attempts >= MAX_REPAIR_ATTEMPTS_PER_GOAL {
                FollowUpDecision::NeedDecision("同一目标版本的自动修复次数已达上限")
            } else {
                FollowUpDecision::Propose(FollowUpAction::RepairConflicts)
            }
        }
        Some(DeliveryObservation::Waiting(_)) => FollowUpDecision::Verify,
        Some(DeliveryObservation::Blocked(note)) => FollowUpDecision::NeedDecision(note),
        None => FollowUpDecision::Verify,
    }
}

/// One ticket's probe pacing and overlap guard. It coalesces repeated
/// triggers while a probe is in flight, grows a bounded backoff on failure,
/// and rejects a completion whose token was superseded or belongs to an
/// earlier tracker epoch (a restart).
#[derive(Debug)]
pub struct ProbeTracker {
    epoch: u64,
    generation: u64,
    in_flight: Option<u64>,
    applied: u64,
    failures: u32,
    unchanged: u32,
    next_at: Option<Instant>,
    initial: Duration,
    maximum: Duration,
}

static NEXT_TRACKER_EPOCH: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProbeToken {
    epoch: u64,
    generation: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeOutcome {
    Changed,
    Unchanged,
    Failed,
    RateLimited,
}

impl ProbeTracker {
    pub fn new() -> Self {
        Self {
            epoch: NEXT_TRACKER_EPOCH.fetch_add(1, Ordering::Relaxed),
            generation: 0,
            in_flight: None,
            applied: 0,
            failures: 0,
            unchanged: 0,
            next_at: None,
            initial: PROBE_INITIAL,
            maximum: PROBE_MAX,
        }
    }

    pub fn with_bounds(initial: Duration, maximum: Duration) -> Self {
        let mut tracker = Self::new();
        tracker.initial = initial;
        tracker.maximum = maximum;
        tracker
    }

    /// Whether a fresh probe is due and no probe is already in flight.
    pub fn try_begin(&mut self, now: Instant) -> Option<ProbeToken> {
        if self.in_flight.is_some() || self.next_at.is_some_and(|at| now < at) {
            return None;
        }
        self.generation += 1;
        self.in_flight = Some(self.generation);
        Some(ProbeToken {
            epoch: self.epoch,
            generation: self.generation,
        })
    }

    /// Accept and account one probe completion. False means the result is
    /// stale: the token belongs to another epoch or probe.
    pub fn complete(&mut self, token: ProbeToken, outcome: ProbeOutcome, now: Instant) -> bool {
        if token.epoch != self.epoch || self.in_flight != Some(token.generation) {
            return false;
        }
        let delay = self.delay_for(outcome);
        self.complete_after(token, outcome, delay, now)
    }

    /// Account one completion with a delay chosen by the caller (the durable
    /// verified-retry policy), keeping the same token/epoch guards.
    pub fn complete_after(
        &mut self,
        token: ProbeToken,
        outcome: ProbeOutcome,
        delay: Duration,
        now: Instant,
    ) -> bool {
        if token.epoch != self.epoch || self.in_flight != Some(token.generation) {
            return false;
        }
        self.in_flight = None;
        self.applied = token.generation;
        self.observe(outcome);
        self.next_at = Some(now + delay);
        true
    }

    /// Resume pacing after a restart: the next probe is due at `at`.
    pub fn defer_until(&mut self, at: Instant) {
        self.next_at = Some(at);
    }

    fn delay_for(&self, outcome: ProbeOutcome) -> Duration {
        match outcome {
            ProbeOutcome::Changed => self.initial,
            ProbeOutcome::Unchanged => self
                .initial
                .saturating_mul(1u32 << self.unchanged.min(8))
                .min(self.maximum),
            ProbeOutcome::Failed => self
                .initial
                .saturating_mul(1u32 << self.failures.min(8))
                .min(self.maximum),
            ProbeOutcome::RateLimited => PROBE_RATE_LIMITED,
        }
    }

    fn observe(&mut self, outcome: ProbeOutcome) {
        match outcome {
            ProbeOutcome::Changed => {
                self.failures = 0;
                self.unchanged = 0;
            }
            ProbeOutcome::Unchanged => {
                self.failures = 0;
                self.unchanged = self.unchanged.saturating_add(1);
            }
            ProbeOutcome::Failed => {
                self.failures = self.failures.saturating_add(1);
                self.unchanged = 0;
            }
            ProbeOutcome::RateLimited => {
                self.failures = self.failures.saturating_add(1);
                self.unchanged = 0;
            }
        }
    }

    pub fn due_in(&self, now: Instant) -> Option<Duration> {
        self.next_at.map(|at| at.saturating_duration_since(now))
    }

    pub fn is_in_flight(&self) -> bool {
        self.in_flight.is_some()
    }

    pub fn applied_generation(&self) -> u64 {
        self.applied
    }
}

impl Default for ProbeTracker {
    fn default() -> Self {
        Self::new()
    }
}

pub const TRIAGE_MAX_TOOL_CALLS: usize = 3;
pub const TRIAGE_MAX_DECISION_ROUNDS: usize = 1;

/// The entire tool surface of read-only triage. It is a closed enum rather
/// than a name string: no write, send, merge or worker tool is representable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TriageTool {
    ReadFile(String),
    ListDirectory(String),
    SearchText(String),
    GitShow(String),
    GitLog(String),
    PullRequestDetail(String),
    CheckSummary(String),
}

impl TriageTool {
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "read_file" => Some(Self::ReadFile(String::new())),
            "list_directory" => Some(Self::ListDirectory(String::new())),
            "search_text" => Some(Self::SearchText(String::new())),
            "git_show" => Some(Self::GitShow(String::new())),
            "git_log" => Some(Self::GitLog(String::new())),
            "pull_request_detail" => Some(Self::PullRequestDetail(String::new())),
            "check_summary" => Some(Self::CheckSummary(String::new())),
            _ => None,
        }
    }

    pub fn is_read_only(&self) -> bool {
        // Constructed only by this enum; every variant is a read.
        true
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TriageJudgment {
    pub conclusion: String,
    pub evidence_refs: Vec<String>,
    pub proposal: FollowUpDecision,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TriageError {
    ToolCallBudgetExhausted,
    DecisionRoundExhausted,
    ToolNotAllowed(String),
    TriageClosed,
}

/// A bounded turn budget for one read-only triage task.
#[derive(Debug)]
pub struct TriageBudget {
    tool_calls_left: usize,
    decision_rounds_left: usize,
    closed: bool,
}

impl TriageBudget {
    pub fn new() -> Self {
        Self {
            tool_calls_left: TRIAGE_MAX_TOOL_CALLS,
            decision_rounds_left: TRIAGE_MAX_DECISION_ROUNDS,
            closed: false,
        }
    }

    pub fn invoke(&mut self, tool_name: &str) -> Result<TriageTool, TriageError> {
        if self.closed {
            return Err(TriageError::TriageClosed);
        }
        if self.tool_calls_left == 0 {
            return Err(TriageError::ToolCallBudgetExhausted);
        }
        let Some(tool) = TriageTool::from_name(tool_name) else {
            return Err(TriageError::ToolNotAllowed(tool_name.to_string()));
        };
        self.tool_calls_left -= 1;
        Ok(tool)
    }

    pub fn decide(&mut self, judgment: TriageJudgment) -> Result<TriageJudgment, TriageError> {
        if self.closed {
            return Err(TriageError::TriageClosed);
        }
        if self.decision_rounds_left == 0 {
            return Err(TriageError::DecisionRoundExhausted);
        }
        self.decision_rounds_left -= 1;
        self.closed = true;
        Ok(judgment)
    }
}

impl Default for TriageBudget {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nia_proto::bot::{ProjectBinding, TicketStatus};

    fn ticket() -> Ticket {
        Ticket {
            id: "NIA-1".into(),
            bot_id: "bot".into(),
            number: 1,
            title: "fix".into(),
            branch_slug: String::new(),
            brief: "fix".into(),
            done_means: "ci".into(),
            request: "fix".into(),
            status: TicketStatus::Waiting,
            control_stage: nia_proto::bot::ControlStage::Open,
            last_seq: 0,
            result_revision: 3,
            goal_revision: 2,
            control_revision: 0,
            paused: false,
            review_pending: false,
            need: None,
            project: ProjectBinding {
                space_id: "space".into(),
                alias: "p".into(),
                base_branch: "main".into(),
                checkout: nia_proto::bot::CheckoutMode::Worktree,
                instructions: String::new(),
            },
            worker_chat_id: Some("chat".into()),
            worktree: None,
            attempt: 1,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            closed_at: None,
            result: None,
            completion_policy: nia_proto::bot::TicketCompletionPolicy::VerifiedPullRequest,
            archived: false,
        }
    }

    fn grant(mode: OutcomeAutomation) -> OutcomeGrant {
        OutcomeGrant {
            bot_id: "bot".into(),
            space_id: "space".into(),
            repository: "acme/nia".into(),
            base_branch: "main".into(),
            mode,
            revision: 1,
            expires_at: Some(Utc::now() + chrono::Duration::hours(1)),
        }
    }

    fn observation(ci: CiClassification) -> Observation {
        Observation {
            ticket_id: "NIA-1".into(),
            goal_revision: 2,
            control_revision: ticket().control_revision,
            result_revision: 3,
            source: EvidenceSource::Checks,
            freshness: Freshness::Fresh,
            observed_at: Utc::now(),
            delivery: None,
            ci,
        }
    }

    #[test]
    fn absent_expired_and_wrong_scope_grants_do_not_authorize() {
        let ticket = ticket();
        let now = Utc::now();
        assert!(!grant_allows(
            None,
            &ticket,
            Some("acme/nia"),
            FollowUpAction::RepairChecks,
            now
        ));
        let mut expired = grant(OutcomeAutomation::RepairChecks);
        expired.expires_at = Some(now - chrono::Duration::seconds(1));
        assert!(!grant_allows(
            Some(&expired),
            &ticket,
            Some("acme/nia"),
            FollowUpAction::RepairChecks,
            now
        ));
        assert!(!grant_allows(
            Some(&grant(OutcomeAutomation::Observe)),
            &ticket,
            Some("acme/nia"),
            FollowUpAction::RepairChecks,
            now
        ));
        assert!(!grant_allows(
            Some(&grant(OutcomeAutomation::RepairChecks)),
            &ticket,
            Some("other/nia"),
            FollowUpAction::RepairChecks,
            now
        ));
        assert!(grant_allows(
            Some(&grant(OutcomeAutomation::RepairChecks)),
            &ticket,
            Some("ACME/NIA"),
            FollowUpAction::RepairChecks,
            now
        ));
    }

    #[test]
    fn merge_and_publish_fail_closed_without_both_conditions() {
        assert!(!protected_outcome_permitted(false, false));
        assert!(!protected_outcome_permitted(true, false));
        assert!(!protected_outcome_permitted(false, true));
        assert!(protected_outcome_permitted(true, true));
    }

    #[test]
    fn decisions_never_turn_stale_unknown_or_worker_claims_into_actions() {
        let ticket = ticket();
        let now = Utc::now();
        let g = grant(OutcomeAutomation::RepairChecks);
        let mut o = observation(CiClassification::CodeFailure);
        o.freshness = Freshness::Stale;
        assert_eq!(
            decide(&ticket, &o, 0, Some(&g), Some("acme/nia"), now),
            FollowUpDecision::Verify
        );
        o.freshness = Freshness::Unknown;
        assert_eq!(
            decide(&ticket, &o, 0, Some(&g), Some("acme/nia"), now),
            FollowUpDecision::Verify
        );
        let mut worker = observation(CiClassification::Passing);
        worker.source = EvidenceSource::WorkerReport;
        assert_eq!(
            decide(&ticket, &worker, 0, Some(&g), Some("acme/nia"), now),
            FollowUpDecision::Wait
        );
        let mut old = observation(CiClassification::CodeFailure);
        old.goal_revision = 1;
        assert_eq!(
            decide(&ticket, &old, 0, Some(&g), Some("acme/nia"), now),
            FollowUpDecision::Wait
        );
        assert_eq!(
            decide(
                &ticket,
                &observation(CiClassification::Unknown),
                0,
                Some(&g),
                Some("acme/nia"),
                now
            ),
            FollowUpDecision::Triage("CI 结果无法安全归类")
        );
    }

    #[test]
    fn only_current_passing_checks_with_ready_evidence_can_complete() {
        let ticket = ticket();
        let now = Utc::now();
        let mut reading = observation(CiClassification::Passing);
        assert_eq!(decide(&ticket, &reading, 0, None, None, now), FollowUpDecision::Verify);
        let (head, base) = ("a".repeat(40), "b".repeat(40));
        reading.delivery = Some(DeliveryObservation::Ready { head: head.clone(), base: base.clone() });
        assert_eq!(decide(&ticket, &reading, 0, None, None, now), FollowUpDecision::Complete { head, base });
        reading.control_revision += 1;
        assert_eq!(decide(&ticket, &reading, 0, None, None, now), FollowUpDecision::Wait);
    }

    #[test]
    fn a_draft_or_other_pr_wait_does_not_start_triage() {
        let ticket = ticket();
        let mut reading = observation(CiClassification::Unknown);
        reading.source = EvidenceSource::PullRequest;
        reading.delivery = Some(DeliveryObservation::Waiting("草稿"));
        assert_eq!(decide(&ticket, &reading, 0, None, None, Utc::now()), FollowUpDecision::Verify);
    }

    #[test]
    fn ci_classification_can_retry_only_with_grant_and_budget() {
        let ticket = ticket();
        let now = Utc::now();
        let g = grant(OutcomeAutomation::RepairChecks);
        assert_eq!(
            decide(
                &ticket,
                &observation(CiClassification::CodeFailure),
                0,
                Some(&g),
                Some("acme/nia"),
                now
            ),
            FollowUpDecision::Propose(FollowUpAction::RepairChecks)
        );
        assert_eq!(
            decide(
                &ticket,
                &observation(CiClassification::CodeFailure),
                2,
                Some(&g),
                Some("acme/nia"),
                now
            ),
            FollowUpDecision::NeedDecision("同一目标版本的自动修复次数已达上限")
        );
        assert!(matches!(
            decide(
                &ticket,
                &observation(CiClassification::CodeFailure),
                0,
                None,
                Some("acme/nia"),
                now
            ),
            FollowUpDecision::NeedDecision(_)
        ));
        assert_eq!(
            decide(
                &ticket,
                &observation(CiClassification::StaleRevision),
                0,
                Some(&g),
                Some("acme/nia"),
                now
            ),
            FollowUpDecision::Verify
        );
        assert_eq!(
            decide(
                &ticket,
                &observation(CiClassification::Missing),
                0,
                Some(&g),
                Some("acme/nia"),
                now
            ),
            FollowUpDecision::NeedDecision("项目必需检查缺失或未配置")
        );
    }

    #[test]
    fn probe_tracker_coalesces_backs_off_and_rejects_superseded_tokens() {
        let now = Instant::now();
        let mut tracker =
            ProbeTracker::with_bounds(Duration::from_secs(30), Duration::from_secs(120));
        let first = tracker.try_begin(now).unwrap();
        assert!(tracker.try_begin(now).is_none());
        assert!(tracker.complete(first, ProbeOutcome::Failed, now));
        assert_eq!(tracker.due_in(now), Some(Duration::from_secs(30)));
        assert!(tracker.try_begin(now).is_none());
        let now = now + Duration::from_secs(30);
        let second = tracker.try_begin(now).unwrap();
        assert!(!tracker.complete(first, ProbeOutcome::Failed, now));
        assert!(tracker.complete(second, ProbeOutcome::Failed, now));
        assert_eq!(tracker.due_in(now), Some(Duration::from_secs(60)));
        let now = now + Duration::from_secs(60);
        let third = tracker.try_begin(now).unwrap();
        assert!(tracker.complete(third, ProbeOutcome::Failed, now));
        assert_eq!(tracker.due_in(now), Some(Duration::from_secs(120)));
        let now = now + Duration::from_secs(120);
        let fourth = tracker.try_begin(now).unwrap();
        assert!(tracker.complete(fourth, ProbeOutcome::RateLimited, now));
        assert_eq!(tracker.due_in(now), Some(PROBE_RATE_LIMITED));
    }

    #[test]
    fn restart_drops_old_inflight_and_starts_a_new_epoch() {
        let now = Instant::now();
        let mut before = ProbeTracker::new();
        let old = before.try_begin(now).unwrap();
        let mut after = ProbeTracker::new();
        let fresh = after.try_begin(now).unwrap();
        assert!(!after.complete(old, ProbeOutcome::Changed, now));
        assert!(after.complete(fresh, ProbeOutcome::Changed, now));
        assert!(!before.complete(fresh, ProbeOutcome::Changed, now));
    }

    #[test]
    fn verified_retry_policy_separates_transient_failures_from_human_blockers() {
        use ChangeRequestError::*;
        for (error, reason) in [
            (Timeout, "github-timeout"),
            (CommandFailed, "github-request-failed"),
            (Decode, "github-invalid-response"),
            (RateLimited, "github-rate-limited"),
        ] {
            match classify_verify_failure(&error) {
                VerifyDisposition::Retry { hold, rate_limited } => {
                    assert_eq!(hold.reason, reason);
                    assert_eq!(rate_limited, matches!(error, RateLimited));
                }
                other => panic!("{error} should be retryable, got {other:?}"),
            }
        }
        for (error, reason) in [
            (CliUnavailable, "gh-unavailable"),
            (Authentication, "gh-unauthenticated"),
            (UnsupportedRepository, "repository-unsupported"),
            (RepositoryUnavailable, "worktree-repository-mismatch"),
        ] {
            match classify_verify_failure(&error) {
                VerifyDisposition::Human { reason: actual, detail } => {
                    assert_eq!(actual, reason);
                    assert!(!detail.is_empty());
                }
                other => panic!("{error} needs a person, got {other:?}"),
            }
        }
        // Backoff grows 30s → 10 min and never exceeds the cap; a rate limit
        // waits out the provider cooldown instead.
        assert_eq!(verify_retry_delay(1, false), Duration::from_secs(30));
        assert_eq!(verify_retry_delay(2, false), Duration::from_secs(60));
        assert_eq!(verify_retry_delay(3, false), Duration::from_secs(120));
        assert_eq!(verify_retry_delay(6, false), PROBE_MAX);
        assert_eq!(verify_retry_delay(1, true), PROBE_RATE_LIMITED);
        assert_eq!(verify_retry_delay(7, true), PROBE_RATE_LIMITED);
        assert!(verify_retry_delay(VERIFY_MAX_ATTEMPTS, false) <= PROBE_MAX);
    }

    #[test]
    fn verified_reading_retries_only_unsettled_states_not_real_conflicts_or_failures() {
        let reading = |observation: DeliveryObservation, ci: Option<CiClassification>| DeliveryReading {
            repository_id: "R".into(),
            pull_request_id: "PR".into(),
            observation,
            ci,
            head: None,
            base: None,
            check_counts: Default::default(),
            check_signals: vec![],
        };
        let head = "a".repeat(40);
        let base = "b".repeat(40);
        // Not updated yet: pending CI, stale rollup, draft, unknown mergeability.
        for pending in [
            reading(DeliveryObservation::Waiting("等待当前 PR 提交的 CI"), Some(CiClassification::Pending)),
            reading(DeliveryObservation::Waiting("CI 结果属于旧提交，等待当前提交的检查"), Some(CiClassification::StaleRevision)),
            reading(DeliveryObservation::Waiting("等待 PR 退出草稿状态"), Some(CiClassification::Unknown)),
            reading(DeliveryObservation::Waiting("等待 GitHub 确认当前提交是否有冲突"), Some(CiClassification::Unknown)),
        ] {
            assert!(matches!(
                classify_verify_reading(&pending),
                VerifyDisposition::Retry { hold: VerifyHold { reason: "pr-not-updated", .. }, rate_limited: false }
            ));
        }
        // Concrete outcomes are never auto-retried here.
        for settled in [
            reading(DeliveryObservation::Ready { head: head.clone(), base: base.clone() }, Some(CiClassification::Passing)),
            reading(DeliveryObservation::Conflict { head: head.clone(), base: base.clone() }, None),
            reading(DeliveryObservation::Blocked("当前 PR 提交的 CI 未通过"), Some(CiClassification::CodeFailure)),
            reading(DeliveryObservation::Waiting("当前提交还没有可核验的 CI 检查"), Some(CiClassification::Missing)),
        ] {
            assert_eq!(classify_verify_reading(&settled), VerifyDisposition::Settled, "{settled:?}");
        }
    }

    #[test]
    fn explicit_probe_delay_and_defer_keep_the_tracker_guards() {
        let now = Instant::now();
        let mut tracker = ProbeTracker::new();
        tracker.defer_until(now + Duration::from_secs(90));
        assert!(tracker.try_begin(now).is_none());
        let due = tracker.try_begin(now + Duration::from_secs(90)).unwrap();
        assert!(tracker.complete_after(due, ProbeOutcome::Failed, Duration::from_secs(600), now + Duration::from_secs(90)));
        assert_eq!(tracker.due_in(now + Duration::from_secs(90)), Some(Duration::from_secs(600)));
        let again = tracker.try_begin(now + Duration::from_secs(690)).unwrap();
        assert!(!tracker.complete_after(due, ProbeOutcome::Failed, Duration::ZERO, now + Duration::from_secs(690)));
        assert!(tracker.complete_after(again, ProbeOutcome::Failed, Duration::from_secs(600), now + Duration::from_secs(690)));
    }

    #[test]
    fn triage_is_bounded_and_has_no_write_tool() {
        let mut budget = TriageBudget::new();
        assert!(budget.invoke("write_file").is_err());
        assert!(budget.invoke("merge_pull_request").is_err());
        assert!(budget.invoke("read_file").unwrap().is_read_only());
        assert!(budget.invoke("pull_request_detail").is_ok());
        assert!(budget.invoke("check_summary").is_ok());
        assert_eq!(
            budget.invoke("read_file"),
            Err(TriageError::ToolCallBudgetExhausted)
        );
        let judgment = TriageJudgment {
            conclusion: "no evidence".into(),
            evidence_refs: vec![],
            proposal: FollowUpDecision::NeedDecision("x"),
        };
        assert!(budget.decide(judgment).is_ok());
        assert_eq!(
            budget.decide(TriageJudgment {
                conclusion: String::new(),
                evidence_refs: vec![],
                proposal: FollowUpDecision::Wait
            }),
            Err(TriageError::TriageClosed)
        );
    }
}
