//! Worktree cleanup — the engine half of the "Workspace cleanup" settings page.
//!
//! The page has two doors onto the same thing: a person looks at what would
//! go and picks (a preview, then a second confirmation), and a timer runs the
//! same rules unattended. Both go through one scan, so the list the page shows
//! is the list the timer acts on.
//!
//! Nothing here touches the network. Whether a branch is "merged" is decided
//! by comparing its tree against the repository's default branch — the same
//! answer a merged pull request gives, squash-merged or not. Pull-request
//! state is a nicety; the content is the fact.
//!
//! Everything here is device-local: a worktree lives on the disk of the device
//! that made it, so only that device may delete it.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use nia_proto::{
    Chat, WorktreeCleanupCandidate, WorktreeCleanupOutcome, WorktreeCleanupPreview,
    WorktreeCleanupRule, WorktreeCleanupRunResult, WorktreeCleanupSettings, WorktreeCleanupStatus,
};

use crate::EngineError;
use crate::repos::{ManagedWorktree, Repos, WorktreeOrigin};
use crate::sessions::SessionsEngine;
use crate::workspace_host::WorkspaceHost;

/// Where the rules and the last run are kept: `{data_dir}/worktree-cleanup.json`.
const STATE_FILE: &str = "worktree-cleanup.json";
/// The timer never runs more often than this.
const MIN_INTERVAL_MINUTES: u32 = 5;
/// …nor less often than this (a week).
const MAX_INTERVAL_MINUTES: u32 = 7 * 24 * 60;
/// "Inactive" is measured in days; a day is the floor.
const MIN_INACTIVE_DAYS: u32 = 1;
/// Ten years is the ceiling; past it, everything is inactive.
const MAX_INACTIVE_DAYS: u32 = 3650;
/// How often the timer looks at the clock.
const TIMER_TICK: Duration = Duration::from_secs(30);
/// How many worktrees a scan reads at once. One worktree is a handful of git
/// commands and a folder walk; going through a hundred of them one at a time
/// took half a minute, long enough for the page to read as an empty list.
const SCAN_CONCURRENCY: usize = 8;

/// The cleanup of this device: its rules, its last run, and the scan both the
/// page and the timer go through.
pub struct WorktreeCleanup {
    inner: Arc<Inner>,
}

struct Inner {
    data_dir: PathBuf,
    repos: Repos,
    workspace: WorkspaceHost,
    sessions: SessionsEngine,
    state: Mutex<Stored>,
}

/// What we remember between runs: the rules, when the timer last fired, and
/// what it did.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Stored {
    settings: WorktreeCleanupSettings,
    /// When a run last finished.
    last_run_at: Option<DateTime<Utc>>,
    /// What that run did.
    last_run: Option<WorktreeCleanupRunResult>,
    /// When the timer was last (re)started — the next run is one interval
    /// after this.
    timer_started_at: Option<DateTime<Utc>>,
}

impl Stored {
    fn next_run_at(&self, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        if !self.settings.enabled {
            return None;
        }
        let base = self.timer_started_at.unwrap_or(now);
        Some(base + TimeDelta::minutes(i64::from(self.settings.interval_minutes)))
    }
}

/// What git says about one worktree.
#[derive(Debug, Default)]
struct GitFacts {
    branch: String,
    default_branch: Option<String>,
    dirty: bool,
    /// How many files the checkout has edits in.
    dirty_files: usize,
    merged: bool,
    unchanged: bool,
    last_activity_at: Option<DateTime<Utc>>,
    size_bytes: u64,
}

/// What we learned about one worktree.
#[derive(Debug, Default)]
struct Facts {
    branch: String,
    default_branch: Option<String>,
    dirty: bool,
    /// How many files the checkout has edits in.
    dirty_files: usize,
    /// The branch's content is already in the default branch.
    merged: bool,
    /// The branch has no commits of its own against the default branch.
    unchanged: bool,
    /// The last thing that happened in the folder: an edited file, a message.
    last_activity_at: Option<DateTime<Utc>>,
    size_bytes: u64,
    /// A session is running or waiting in here.
    busy: bool,
    /// Sessions pointing at this worktree.
    chat_count: usize,
    agent_created: bool,
}

impl WorktreeCleanup {
    /// Read the rules off disk and get ready.
    pub fn open(
        data_dir: &Path,
        repos: Repos,
        workspace: WorkspaceHost,
        sessions: SessionsEngine,
    ) -> Self {
        let stored = std::fs::read(data_dir.join(STATE_FILE))
            .ok()
            .and_then(|raw| serde_json::from_slice::<Stored>(&raw).ok())
            .unwrap_or_default();
        let mut stored = stored;
        stored.settings = clamp_settings(stored.settings);
        Self {
            inner: Arc::new(Inner {
                data_dir: data_dir.to_path_buf(),
                repos,
                workspace,
                sessions,
                state: Mutex::new(stored),
            }),
        }
    }

    /// The rules, and when the timer next fires.
    pub async fn status(&self) -> WorktreeCleanupStatus {
        let state = self.inner.state.lock().await;
        let now = Utc::now();
        WorktreeCleanupStatus {
            settings: state.settings.clone(),
            next_run_at: state.next_run_at(now).map(|at| at.timestamp()),
            last_run_at: state.last_run_at.map(|at| at.timestamp()),
            last_run: state.last_run.clone(),
        }
    }

    /// Replace the rules. Turning the switch on starts the interval afresh,
    /// so the first run is one interval away rather than immediate.
    pub async fn set(
        &self,
        settings: WorktreeCleanupSettings,
    ) -> Result<WorktreeCleanupStatus, EngineError> {
        let settings = clamp_settings(settings);
        let now = Utc::now();
        {
            let mut state = self.inner.state.lock().await;
            let was_enabled = state.settings.enabled;
            state.settings = settings.clone();
            if settings.enabled && !was_enabled {
                state.timer_started_at = Some(now);
            }
            if !settings.enabled {
                state.timer_started_at = None;
            }
        }
        self.save().await?;
        Ok(self.status().await)
    }

    /// Look at every worktree and say what would go. Deletes nothing.
    ///
    /// `all` returns every worktree (the manual list, where a person picks);
    /// otherwise only the ones a rule matches — `rule` narrows it to one.
    pub async fn preview(
        &self,
        rule: Option<WorktreeCleanupRule>,
        all: bool,
    ) -> Result<WorktreeCleanupPreview, EngineError> {
        let candidates = self.scan(true).await?;
        let candidates = if all {
            candidates
        } else {
            candidates
                .into_iter()
                .filter(|candidate| {
                    candidate.rules.iter().any(|hit| match rule {
                        None => true,
                        Some(want) => *hit == want,
                    })
                })
                .collect()
        };
        Ok(WorktreeCleanupPreview {
            scanned: self.inner.repos.managed_worktrees().len(),
            candidates,
        })
    }

    /// Run the rules. `rule` narrows the run to one rule; `None` runs all of
    /// them. A worktree that fails to go is reported and the rest carry on.
    pub async fn run(
        &self,
        rule: Option<WorktreeCleanupRule>,
    ) -> Result<WorktreeCleanupRunResult, EngineError> {
        let candidates = self.scan(false).await?;
        let mut result = WorktreeCleanupRunResult::default();
        for candidate in candidates {
            let rules: Vec<WorktreeCleanupRule> = candidate
                .rules
                .iter()
                .copied()
                .filter(|hit| match rule {
                    None => true,
                    Some(want) => *hit == want,
                })
                .collect();
            if rules.is_empty() {
                continue;
            }
            if let Some(reason) = candidate.blocked.clone() {
                result.kept.push(WorktreeCleanupOutcome {
                    path: candidate.path.clone(),
                    branch: candidate.branch.clone(),
                    rules,
                    deleted: false,
                    error: Some(reason),
                });
                continue;
            }
            // The world moves between the scan and the removal: look again.
            let repo_path = PathBuf::from(&candidate.repo_path);
            let path = PathBuf::from(&candidate.path);
            let facts = self.facts_of(&path).await;
            if facts.busy {
                result.kept.push(WorktreeCleanupOutcome {
                    path: candidate.path.clone(),
                    branch: candidate.branch.clone(),
                    rules,
                    deleted: false,
                    error: Some("a session started in this worktree".into()),
                });
                continue;
            }
            if facts.dirty {
                result.kept.push(WorktreeCleanupOutcome {
                    path: candidate.path.clone(),
                    branch: candidate.branch.clone(),
                    rules,
                    deleted: false,
                    error: Some("the worktree has uncommitted changes".into()),
                });
                continue;
            }
            match self.inner.repos.delete_worktree(&repo_path, &path).await {
                Ok(()) => {
                    tracing::info!(
                        path = %candidate.path,
                        branch = %candidate.branch,
                        rules = ?rules,
                        "worktree removed by the cleanup"
                    );
                    result.deleted.push(WorktreeCleanupOutcome {
                        path: candidate.path.clone(),
                        branch: candidate.branch.clone(),
                        rules,
                        deleted: true,
                        error: None,
                    });
                }
                Err(err) => {
                    tracing::warn!(
                        path = %candidate.path,
                        error = %err,
                        "worktree cleanup could not remove the worktree"
                    );
                    result.failed.push(WorktreeCleanupOutcome {
                        path: candidate.path.clone(),
                        branch: candidate.branch.clone(),
                        rules,
                        deleted: false,
                        error: Some(err.to_string()),
                    });
                }
            }
        }
        let now = Utc::now();
        {
            let mut state = self.inner.state.lock().await;
            state.last_run_at = Some(now);
            state.last_run = Some(result.clone());
            state.timer_started_at = Some(now);
        }
        self.save().await?;
        Ok(result)
    }

    /// Remove the worktrees the person picked, by hand.
    ///
    /// The automatic rules never force: a dirty checkout is held back. A
    /// person who says so can still remove one — but never one with a session
    /// running in it, which would take the work out from under the agent.
    pub async fn delete_worktrees(
        &self,
        paths: Vec<String>,
        force: bool,
    ) -> Result<WorktreeCleanupRunResult, EngineError> {
        let mut result = WorktreeCleanupRunResult::default();
        for path in paths {
            let Some(managed) = self.managed_of(&path) else {
                result.failed.push(WorktreeCleanupOutcome {
                    path,
                    branch: String::new(),
                    rules: Vec::new(),
                    deleted: false,
                    error: Some("not a worktree of this device".into()),
                });
                continue;
            };
            let facts = self.facts_of(&managed.path).await;
            if facts.busy {
                result.kept.push(WorktreeCleanupOutcome {
                    path,
                    branch: facts.branch.clone(),
                    rules: Vec::new(),
                    deleted: false,
                    error: Some("a session is running in this worktree".into()),
                });
                continue;
            }
            if facts.dirty && !force {
                result.kept.push(WorktreeCleanupOutcome {
                    path,
                    branch: facts.branch.clone(),
                    rules: Vec::new(),
                    deleted: false,
                    error: Some("the worktree has uncommitted changes".into()),
                });
                continue;
            }
            match self
                .inner
                .repos
                .delete_worktree(&managed.repo_path, &managed.path)
                .await
            {
                Ok(()) => {
                    tracing::info!(
                        path = %managed.path.display(),
                        branch = %facts.branch,
                        "worktree removed by hand"
                    );
                    result.deleted.push(WorktreeCleanupOutcome {
                        path: managed.path.to_string_lossy().into_owned(),
                        branch: facts.branch.clone(),
                        rules: Vec::new(),
                        deleted: true,
                        error: None,
                    });
                }
                Err(err) => {
                    result.failed.push(WorktreeCleanupOutcome {
                        path: managed.path.to_string_lossy().into_owned(),
                        branch: facts.branch.clone(),
                        rules: Vec::new(),
                        deleted: false,
                        error: Some(err.to_string()),
                    });
                }
            }
        }
        Ok(result)
    }

    /// Start the timer. It fires every [`TIMER_TICK`] and runs the rules when
    /// an interval has passed.
    pub fn spawn_timer(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        let cleanup = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(TIMER_TICK).await;
                if !cleanup.due().await {
                    continue;
                }
                match cleanup.run(None).await {
                    Ok(result) => {
                        tracing::info!(
                            deleted = result.deleted.len(),
                            kept = result.kept.len(),
                            failed = result.failed.len(),
                            "worktree cleanup ran"
                        );
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "worktree cleanup run failed");
                    }
                }
            }
        })
    }

    /// Whether the timer owes a run.
    async fn due(&self) -> bool {
        let state = self.inner.state.lock().await;
        match state.next_run_at(Utc::now()) {
            Some(at) => Utc::now() >= at,
            None => false,
        }
    }

    /// Every worktree of this device, with the rules it matches.
    ///
    /// `for_preview` counts a rule as matching even when its switch is off:
    /// the preview answers "what would this rule catch", not "what would it
    /// catch with the switches as they are". What is *blocked* is always read
    /// from the settings as they are.
    async fn scan(&self, for_preview: bool) -> Result<Vec<WorktreeCleanupCandidate>, EngineError> {
        let settings = self.inner.state.lock().await.settings.clone();
        let matches = if for_preview {
            WorktreeCleanupSettings {
                merged: true,
                unchanged: true,
                inactive: true,
                ..settings.clone()
            }
        } else {
            settings.clone()
        };
        let worktrees = self.inner.repos.managed_worktrees();
        // The chats and the sessions running in them are the same for every
        // worktree: read them once, not once per checkout.
        let chats = self.inner.workspace.read_chats().unwrap_or_default();
        let busy_chats: HashSet<String> =
            self.inner.sessions.chats_with_work().into_iter().collect();
        let inner = Arc::clone(&self.inner);
        // `buffered` keeps the worktrees in the order they were listed.
        let found: Vec<Option<WorktreeCleanupCandidate>> = futures::stream::iter(worktrees)
            .map(|worktree| {
                let inner = Arc::clone(&inner);
                let matches = &matches;
                let settings = &settings;
                let chats = &chats;
                let busy_chats = &busy_chats;
                async move {
                    let facts = facts_in(&inner, &worktree.path, chats, busy_chats).await;
                    if facts.branch.is_empty() {
                        // A detached HEAD is not a branch to judge; leave it alone.
                        return None;
                    }
                    let rules = rules_for(matches, &facts);
                    let blocked = blocked_reason(settings, &facts);
                    Some(WorktreeCleanupCandidate {
                        path: worktree.path.to_string_lossy().into_owned(),
                        repo_path: worktree.repo_path.to_string_lossy().into_owned(),
                        repo_name: worktree.repo_name.clone(),
                        branch: facts.branch.clone(),
                        name: worktree.name.clone(),
                        default_branch: facts.default_branch.clone(),
                        rules,
                        dirty: facts.dirty,
                        dirty_files: facts.dirty_files as u32,
                        size_bytes: facts.size_bytes,
                        last_activity_at: facts.last_activity_at.map(|at| at.timestamp()),
                        busy: facts.busy,
                        agent_created: facts.agent_created,
                        blocked,
                        chat_count: facts.chat_count,
                    })
                }
            })
            .buffered(SCAN_CONCURRENCY)
            .collect()
            .await;
        Ok(found.into_iter().flatten().collect())
    }

    /// Learn everything we need about one worktree.
    async fn facts_of(&self, worktree: &Path) -> Facts {
        let chats = self.inner.workspace.read_chats().unwrap_or_default();
        let busy_chats: HashSet<String> =
            self.inner.sessions.chats_with_work().into_iter().collect();
        facts_in(&self.inner, worktree, &chats, &busy_chats).await
    }


    /// The worktree at `path`, if it is one of ours.
    fn managed_of(&self, path: &str) -> Option<ManagedWorktree> {
        let wanted = PathBuf::from(path);
        self.inner
            .repos
            .managed_worktrees()
            .into_iter()
            .find(|worktree| worktree.path == wanted)
    }

    /// Write the rules and the last run to disk.
    async fn save(&self) -> Result<(), EngineError> {
        let json = {
            let state = self.inner.state.lock().await;
            serde_json::to_vec_pretty(&*state)
                .map_err(|err| EngineError::Other(format!("worktree cleanup state: {err}")))?
        };
        let path = self.inner.data_dir.join(STATE_FILE);
        let tmp = self
            .inner
            .data_dir
            .join(format!(".{STATE_FILE}.{}.tmp", std::process::id()));
        std::fs::create_dir_all(&self.inner.data_dir)?;
        std::fs::write(&tmp, json)?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }
}

/// Learn everything we need about one worktree, against the chats and the
/// running sessions a scan read once.
async fn facts_in(
    inner: &Inner,
    worktree: &Path,
    chats: &[Chat],
    busy_chats: &HashSet<String>,
) -> Facts {
    let path = worktree.to_path_buf();
    let git = git_facts(&inner.repos, &path).await;
    let mut last_activity_at = git.last_activity_at;

    let mut busy = false;
    let mut chat_count = 0usize;
    for chat in chats {
        let Some(cwd) = chat.cwd.as_deref() else {
            continue;
        };
        if !Path::new(cwd).starts_with(&path) {
            continue;
        }
        chat_count += 1;
        if busy_chats.contains(&chat.id) {
            busy = true;
        }
        if let Some(at) = chat.last_message_at {
            last_activity_at = later(last_activity_at, at);
        }
    }

    Facts {
        branch: git.branch,
        default_branch: git.default_branch,
        dirty: git.dirty,
        dirty_files: git.dirty_files,
        merged: git.merged,
        unchanged: git.unchanged,
        last_activity_at,
        size_bytes: git.size_bytes,
        busy,
        chat_count,
        agent_created: inner.repos.origin_of(&path) == WorktreeOrigin::Agent,
    }
}

impl Facts {
    /// Nothing has happened here for `days` days.
    fn is_inactive(&self, days: u32) -> bool {
        let Some(last) = self.last_activity_at else {
            // Never touched: a checkout with no commit and no edit. It is as
            // inactive as it gets.
            return true;
        };
        last < Utc::now() - TimeDelta::days(i64::from(days))
    }
}

/// The later of two moments.
fn later(left: Option<DateTime<Utc>>, right: DateTime<Utc>) -> Option<DateTime<Utc>> {
    Some(match left {
        Some(left) if left > right => left,
        _ => right,
    })
}

/// The files `git status --porcelain` says differ, as paths relative to the
/// worktree root.
fn porcelain_paths(status: &str) -> Vec<String> {
    let mut paths = Vec::new();
    for line in status.lines() {
        let Some(entry) = line.get(3..) else {
            continue;
        };
        let entry = entry.trim();
        if entry.is_empty() {
            continue;
        }
        // A rename reads `old -> new`; the new name is the one on disk.
        let path = entry.rsplit(" -> ").next().unwrap_or(entry);
        let path = path.trim_matches('"');
        if !path.is_empty() {
            paths.push(path.to_string());
        }
    }
    paths
}

/// How much disk a folder takes, in bytes.
fn dir_size(path: &Path) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.is_dir() {
                stack.push(entry.path());
            } else {
                total = total.saturating_add(meta.len());
            }
        }
    }
    total
}

/// Keep the numbers a person could have typed into a sane range.
fn clamp_settings(mut settings: WorktreeCleanupSettings) -> WorktreeCleanupSettings {
    settings.interval_minutes = settings.interval_minutes.clamp(MIN_INTERVAL_MINUTES, MAX_INTERVAL_MINUTES);
    settings.inactive_days = settings.inactive_days.clamp(MIN_INACTIVE_DAYS, MAX_INACTIVE_DAYS);
    settings
}


/// The branch the rules compare against: the repository's default branch.
///
/// `origin/HEAD` says it when the remote set it; otherwise the usual names
/// are tried. When none of them answers, the worktree matches nothing — we
/// would rather keep a checkout than judge it against the wrong branch.
async fn default_branch(repos: &Repos, path: &Path) -> Option<String> {
    if let Ok(out) = repos.git(&["rev-parse", "--abbrev-ref", "origin/HEAD"], Some(path)).await {
        let name = out.trim();
        if !name.is_empty() && name != "origin/HEAD" {
            return Some(name.to_string());
        }
    }
    for candidate in [
        "origin/main",
        "origin/master",
        "origin/develop",
        "main",
        "master",
        "develop",
    ] {
        let exists = repos
            .git(
                &["show-ref", "--verify", "--quiet", &format!("refs/heads/{candidate}")],
                Some(path),
            )
            .await
            .is_ok();
        if exists {
            return Some(candidate.to_string());
        }
        let remote = repos
            .git(
                &[
                    "show-ref",
                    "--verify",
                    "--quiet",
                    &format!("refs/remotes/{candidate}"),
                ],
                Some(path),
            )
            .await
            .is_ok();
        if remote {
            return Some(candidate.to_string());
        }
    }
    None
}

/// What git says about one worktree: its branch, the branch it is judged
/// against, whether it holds unsaved work, and what the two branch rules
/// say about it.
async fn git_facts(repos: &Repos, path: &Path) -> GitFacts {
    let branch = repos
        .git(&["branch", "--show-current"], Some(path))
        .await
        .map(|out| out.trim().to_string())
        .unwrap_or_default();
    let default_branch = default_branch(repos, path).await;
    let status = repos.git(&["status", "--porcelain"], Some(path)).await;
    // A git we cannot read is a worktree we do not touch.
    let (dirty, changed_paths) = match status {
        Ok(out) if out.trim().is_empty() => (false, Vec::new()),
        Ok(out) => (true, porcelain_paths(&out)),
        Err(_) => (true, Vec::new()),
    };
    let dirty_files = changed_paths.len();
    let mut merged = false;
    let mut unchanged = false;
    let mut last_commit_at = None;    if let Some(default) = default_branch.as_deref() {
        merged = repos
            .git(&["diff", "--quiet", default, "HEAD"], Some(path))
            .await
            .is_ok();
        unchanged = repos
            .git(&["rev-list", "--count", &format!("{default}..HEAD")], Some(path))
            .await
            .ok()
            .and_then(|out| out.trim().parse::<u64>().ok())
            .is_some_and(|count| count == 0);
        last_commit_at = repos
            .git(&["log", "-1", "--format=%ct"], Some(path))
            .await
            .ok()
            .and_then(|out| out.trim().parse::<i64>().ok())
            .and_then(|secs| DateTime::from_timestamp(secs, 0));
    }

    let mut last_activity_at = last_commit_at;
    // An edit is activity too: the folder's own mtime, and the files git
    // says differ from the default branch.
    if let Ok(meta) = std::fs::metadata(path) {
        if let Ok(modified) = meta.modified() {
            last_activity_at = later(last_activity_at, modified.into());
        }
    }
    for changed in &changed_paths {
        if let Ok(meta) = std::fs::metadata(path.join(changed)) {
            if let Ok(modified) = meta.modified() {
                last_activity_at = later(last_activity_at, modified.into());
            }
        }
    }

    let size_bytes = tokio::task::spawn_blocking({
        let path = path.to_path_buf();
        move || dir_size(&path)
    })
    .await
    .unwrap_or(0);

    GitFacts {
        branch,
        default_branch,
        dirty,
        dirty_files,
        merged,
        unchanged,
        last_activity_at,
        size_bytes,
    }
}


/// Which rules a worktree matches.
fn rules_for(settings: &WorktreeCleanupSettings, facts: &Facts) -> Vec<WorktreeCleanupRule> {
    let mut rules = Vec::new();
    if facts.dirty {
        // Uncommitted work is never "merged" and never "unchanged", and an
        // inactive worktree with edits in it is somebody's work in progress.
        return rules;
    }
    if settings.merged && facts.merged {
        rules.push(WorktreeCleanupRule::Merged);
    }
    if settings.unchanged && facts.unchanged {
        rules.push(WorktreeCleanupRule::Unchanged);
    }
    if settings.inactive && facts.is_inactive(settings.inactive_days) {
        rules.push(WorktreeCleanupRule::Inactive);
    }
    rules
}

/// Why the cleanup would hold this worktree back, whatever matched.
fn blocked_reason(settings: &WorktreeCleanupSettings, facts: &Facts) -> Option<String> {
    if facts.busy {
        return Some("a session is running in this worktree".into());
    }
    if facts.dirty {
        return Some("the worktree has uncommitted changes".into());
    }
    if facts.default_branch.is_none() {
        return Some("the repository has no default branch to compare against".into());
    }
    if facts.agent_created && !settings.include_agent_worktrees {
        return Some("an agent asked for this worktree".into());
    }
    None
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::repos::Repos;

    /// A repository with one commit on `main` and a worktree beside it.
    struct Sample {
        _dir: tempfile::TempDir,
        repos: Repos,
        repo: PathBuf,
        worktree: PathBuf,
    }

    impl Sample {
        /// A commit in the worktree, on its own branch.
        async fn commit_in_worktree(&self, message: &str) {
            std::fs::write(self.worktree.join("note.txt"), message).expect("a file to commit");
            self.repos
                .git(&["add", "."], Some(&self.worktree))
                .await
                .expect("git add");
            self.repos
                .git(&["commit", "-m", message], Some(&self.worktree))
                .await
                .expect("git commit");
        }
    }

    async fn sample() -> Sample {
        let dir = tempfile::tempdir().expect("a temp dir");
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).expect("the repo folder");
        let repos =
            Repos::with_worktrees_root(dir.path(), "device", dir.path().join("worktrees"));
        repos
            .git(&["init", "-b", "main"], Some(&repo))
            .await
            .expect("git init");
        repos
            .git(&["config", "user.email", "noreply@example.com"], Some(&repo))
            .await
            .expect("the email");
        repos
            .git(&["config", "user.name", "Nia Test"], Some(&repo))
            .await
            .expect("the name");
        std::fs::write(repo.join("README.md"), "hello\n").expect("the readme");
        repos.git(&["add", "."], Some(&repo)).await.expect("git add");
        repos
            .git(&["commit", "-m", "first"], Some(&repo))
            .await
            .expect("git commit");
        let worktree = dir.path().join("worktrees").join("repo").join("feature");
        repos
            .git(
                &[
                    "worktree",
                    "add",
                    "-b",
                    "feature",
                    worktree.to_str().expect("a path"),
                    "main",
                ],
                Some(&repo),
            )
            .await
            .expect("git worktree add");
        Sample {
            _dir: dir,
            repos,
            repo,
            worktree,
        }
    }

    #[tokio::test]
    async fn the_default_branch_is_the_repositorys_own() {
        let sample = sample().await;
        assert_eq!(
            default_branch(&sample.repos, &sample.worktree).await.as_deref(),
            Some("main")
        );
    }

    #[tokio::test]
    async fn a_worktree_with_its_own_commit_matches_neither_rule() {
        let sample = sample().await;
        sample.commit_in_worktree("work in progress").await;
        let facts = git_facts(&sample.repos, &sample.worktree).await;
        assert!(!facts.merged, "its commit is not in main yet");
        assert!(!facts.unchanged, "it has a commit of its own");
        assert!(!facts.dirty, "the commit is saved");
    }

    #[tokio::test]
    async fn a_worktree_whose_work_landed_in_main_counts_as_merged() {
        let sample = sample().await;
        sample.commit_in_worktree("the work").await;
        sample
            .repos
            .git(&["merge", "feature"], Some(&sample.repo))
            .await
            .expect("git merge");
        let facts = git_facts(&sample.repos, &sample.worktree).await;
        assert!(facts.merged, "main holds what the worktree holds");
        assert!(facts.unchanged, "main holds the commit too");
    }

    #[tokio::test]
    async fn unsaved_work_matches_no_rule() {
        let sample = sample().await;
        std::fs::write(sample.worktree.join("README.md"), "changed\n").expect("an edit");
        let git = git_facts(&sample.repos, &sample.worktree).await;
        assert!(git.dirty);
        let facts = Facts {
            branch: git.branch,
            default_branch: git.default_branch,
            dirty: git.dirty,
            merged: git.merged,
            unchanged: git.unchanged,
            last_activity_at: git.last_activity_at,
            size_bytes: git.size_bytes,
            ..Facts::default()
        };
        let settings = WorktreeCleanupSettings::default();
        assert!(
            rules_for(&settings, &facts).is_empty(),
            "uncommitted work is never a match"
        );
    }

    #[test]
    fn a_worktree_nobody_touched_for_a_month_is_inactive() {
        let old = Facts {
            last_activity_at: Some(Utc::now() - TimeDelta::days(31)),
            ..Facts::default()
        };
        assert!(old.is_inactive(30));
        let recent = Facts {
            last_activity_at: Some(Utc::now() - TimeDelta::days(2)),
            ..Facts::default()
        };
        assert!(!recent.is_inactive(30));
    }

    #[test]
    fn an_agent_worktree_is_held_back_unless_asked_for() {
        let facts = Facts {
            default_branch: Some("main".into()),
            agent_created: true,
            ..Facts::default()
        };
        let settings = WorktreeCleanupSettings::default();
        assert!(blocked_reason(&settings, &facts).is_some());
        let settings = WorktreeCleanupSettings {
            include_agent_worktrees: true,
            ..WorktreeCleanupSettings::default()
        };
        assert!(blocked_reason(&settings, &facts).is_none());
    }
}
