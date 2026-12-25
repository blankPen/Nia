//! Worktrees a Bot made that nobody owns any more.
//!
//! A worker gets its own checkout, and the checkout outlives the dispatch
//! that made it: the ticket is closed, the dispatch died before writing the
//! checkout down, the engine was killed halfway. Those checkouts are orphans,
//! and they are the only thing that grows without bound when a Bot works a
//! lot.
//!
//! Two things make a checkout an orphan, and the ledger is what tells them
//! apart:
//!
//! * **The ledger knows it, the ticket does not want it.** The dispatch
//!   finished, the ticket is done or cancelled — the checkout is left over.
//! * **The ledger does not know it.** The dispatch died between making the
//!   checkout and writing it down. The branch still says who made it
//!   (`nia/NIA-…` is a Bot worker's branch; older ones were `nia/tk-…`).
//!
//! Cleaning one up is destructive, so it is only done when the checkout has
//! nothing to lose: no uncommitted changes, and no commits of its own
//! against the branch it was cut from. Anything else is reported, not
//! touched.

use std::path::Path;

use nia_bot::{WORKTREE_ACTIVE, WORKTREE_CLEANED, WORKTREE_PENDING_CLEANUP};

use crate::bot::BotDeps;

/// The branch namespace Bot workers use.
const WORKER_NAMESPACE: &str = "nia";

/// Why a checkout is an orphan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OrphanReason {
    /// The ticket it belonged to is finished, cancelled or gone.
    TicketGone,
    /// The ledger never heard of it: a dispatch died before writing it down.
    Unrecorded,
}

/// A checkout nobody needs any more.
#[derive(Debug, Clone)]
pub struct OrphanWorktree {
    /// Where it lives on disk.
    pub path: String,
    /// The branch it was cut on.
    pub branch: String,
    /// The repository it was cut from.
    pub repo_path: String,
    /// The ticket it was made for, when the ledger still knows it.
    pub ticket_id: Option<String>,
    /// The branch it was cut from, when the ledger knows it.
    pub base_branch: Option<String>,
    pub reason: OrphanReason,
}

/// What cleanup did, and what it left alone.
#[derive(Debug, Clone, Default)]
pub struct CleanupReport {
    /// The checkouts that were removed (or would be, in a dry run).
    pub removed: Vec<String>,
    /// The checkouts that stayed, and why.
    pub kept: Vec<(String, String)>,
}

/// Every checkout of a Bot that nobody needs any more.
pub async fn list(deps: &BotDeps) -> Vec<OrphanWorktree> {
    let store = deps.bot.store();
    let mut orphans = Vec::new();

    // The ledger's own leftovers: a checkout whose ticket is done or gone.
    for row in store.orphan_worktrees().unwrap_or_default() {
        orphans.push(OrphanWorktree {
            path: row.path.clone(),
            branch: row.branch.clone(),
            repo_path: row.repo_path.clone(),
            ticket_id: Some(row.ticket_id.clone()),
            base_branch: Some(row.base_branch.clone()),
            reason: OrphanReason::TicketGone,
        });
    }

    // The ones the ledger never heard of. The branch says whose they are:
    // a Bot worker's branch is `nia/NIA-…` (or legacy `nia/tk-…`).
    for managed in deps.repos.managed_worktrees() {
        let path = managed.path.to_string_lossy().into_owned();
        if orphans.iter().any(|orphan| orphan.path == path) {
            continue;
        }
        if store.worktree(&path).ok().flatten().is_some() {
            continue;
        }
        let Ok(branch) = deps.repos.current_branch(&managed.path).await else {
            continue;
        };
        if !is_worker_branch(&branch) {
            continue;
        }
        orphans.push(OrphanWorktree {
            path,
            branch,
            repo_path: managed.repo_path.to_string_lossy().into_owned(),
            ticket_id: None,
            base_branch: None,
            reason: OrphanReason::Unrecorded,
        });
    }
    orphans.sort_by(|a, b| a.path.cmp(&b.path));
    orphans
}

/// Whether a branch is a Bot worker's branch.
///
/// Legacy `nia/tk-…` branches are still recognised: checkouts created before
/// tickets were named `NIA-<number>` must remain cleanable.
fn is_worker_branch(branch: &str) -> bool {
    branch
        .strip_prefix(WORKER_NAMESPACE)
        .and_then(|rest| rest.strip_prefix('/'))
        .is_some_and(|slug| slug.starts_with("NIA-") || slug.starts_with("tk-"))
}

/// Remove the orphan checkouts that have nothing to lose.
///
/// A checkout is only removed when it is clean (no uncommitted changes) and
/// its branch has no commits of its own against the branch it was cut from.
/// Anything else is reported and left alone: a person may still be working
/// in it.
pub async fn cleanup(deps: &BotDeps, dry_run: bool) -> CleanupReport {
    let store = deps.bot.store();
    let mut report = CleanupReport::default();
    for orphan in list(deps).await {
        if let Some(reason) = unsafe_to_remove(deps, &orphan).await {
            // The ledger remembers that this one was looked at and left:
            // it is pending cleanup, not unknown.
            let _ = store.set_worktree_state(&orphan.path, WORKTREE_PENDING_CLEANUP);
            report.kept.push((orphan.path.clone(), reason));
            continue;
        }
        if !dry_run {
            let outcome = deps
                .repos
                .delete_worktree(Path::new(&orphan.repo_path), Path::new(&orphan.path))
                .await;
            if let Err(error) = outcome {
                report.kept.push((orphan.path.clone(), error.to_string()));
                continue;
            }
            let _ = store.set_worktree_state(&orphan.path, WORKTREE_CLEANED);
        }
        report.removed.push(orphan.path);
    }
    report
}

/// Why this checkout must not be removed — `None` when it is safe.
async fn unsafe_to_remove(deps: &BotDeps, orphan: &OrphanWorktree) -> Option<String> {
    let base = match orphan.base_branch.as_deref() {
        Some(base) => base.to_string(),
        None => {
            // The ledger never heard of this checkout, so it never wrote down
            // where it was cut from. The repository's own branch is the best
            // guess: it can only make the check stricter, never looser.
            match default_branch(deps, &orphan.repo_path).await {
                Some(base) => base,
                None => {
                    return Some("不知道它是从哪个分支切出来的".to_string());
                }
            }
        }
    };
    let worktree = Path::new(&orphan.path);
    match deps
        .repos
        .git(&["status", "--porcelain"], Some(worktree))
        .await
    {
        Ok(status) if !status.trim().is_empty() => {
            return Some("有未提交的改动".to_string());
        }
        Ok(_) => {}
        Err(error) => return Some(error.to_string()),
    }
    let range = format!("{base}..{}", orphan.branch);
    match deps
        .repos
        .git(&["rev-list", "--count", &range], Some(Path::new(&orphan.repo_path)))
        .await
    {
        Ok(count) if count.trim() != "0" => {
            return Some("分支上有自己的提交".to_string());
        }
        Ok(_) => {}
        Err(error) => return Some(error.to_string()),
    }
    None
}

/// The branch a repository counts as its own.
async fn default_branch(deps: &BotDeps, repo_path: &str) -> Option<String> {
    let repo = Path::new(repo_path);
    for candidate in ["main", "master"] {
        let reference = format!("refs/heads/{candidate}");
        let verified = deps
            .repos
            .git(&["rev-parse", "--verify", &reference], Some(repo))
            .await;
        if verified.is_ok() {
            return Some(candidate.to_string());
        }
    }
    None
}

/// The ledger's view of the checkouts a Bot made.
pub fn recorded(deps: &BotDeps) -> Vec<nia_bot::BotWorktree> {
    deps.bot
        .store()
        .worktrees(Some(WORKTREE_ACTIVE))
        .unwrap_or_default()
}
