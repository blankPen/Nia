//! Dispatch leases: who is running a ticket, and for how long.
//!
//! A dispatch is a claim on a ticket. The claim says three things: which
//! trigger asked for it, which engine process holds it, and how long the
//! holder may stay quiet before the claim counts as lost.
//!
//! Two things can go wrong with a claim, and both are answered here:
//!
//! * **Nobody is holding it any more.** The engine was killed, the watcher
//!   that kept the claim alive went with it. The lease runs out and the
//!   attempt is stale; [`recover_stale`] says what to do with it.
//! * **Somebody is holding it twice.** The same trigger arrived twice, or two
//!   schedulers raced. The claim is taken in one transaction with one
//!   conditional write, so only one of them wins — see
//!   `BotStore::claim_ticket`.

use std::time::Duration;

use chrono::Utc;
use nia_bot::{BotStore, DispatchLease, Recovery};

/// How long a dispatch may stay quiet before it counts as stale.
///
/// Three missed heartbeats and the attempt is gone. It is long enough for a
/// slow worker, short enough that a restart does not leave a ticket stuck
/// for minutes.
pub const LEASE: Duration = Duration::from_secs(90);

/// How often the watcher says the worker is still there.
pub const HEARTBEAT: Duration = Duration::from_secs(30);

/// A new id for one engine's holding of a ledger.
///
/// Every engine that opens a ledger gets its own. A lease held by another id
/// belongs to an engine that is gone — its watcher died with it, so nobody is
/// keeping that lease alive any more.
pub fn new_owner() -> String {
    format!("engine_{}", uuid::Uuid::new_v4())
}

/// A new id for one trigger.
///
/// The trigger is what asked for the dispatch: a ticket was opened, a ticket
/// was retried, a worker finished. The id names it, so the same trigger
/// arriving twice is recognisable as the same one.
pub fn new_event_id(prefix: &str) -> String {
    format!("{prefix}_{}", uuid::Uuid::new_v4())
}

/// The attempts nobody is holding any more.
///
/// Two ways to be in that state: the lease ran out (the worker stopped
/// saying it was there), or the holder is another engine whose process is
/// gone (that process died, and its watcher with it).
///
/// A lease another engine holds is only taken over when that engine's
/// process is gone: two engines may legitimately share a ledger, and the one
/// that is alive is still holding what it holds. Our own leases need no
/// process table — if ours ran out, nobody is watching the worker.
pub fn stale_leases(store: &BotStore, owner: &str) -> Vec<DispatchLease> {
    let pids = store.owner_pids().unwrap_or_default();
    let mut stale = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut consider = |lease: DispatchLease| {
        if !seen.insert(lease.attempt_key.clone()) {
            return;
        }
        if lease.owner != owner {
            // Another engine holds this one. It is only lost when that
            // process is gone: an engine that is still running may be
            // holding the lease on purpose.
            let Some(pid) = pids.get(&lease.owner) else {
                return;
            };
            if process_is_alive(*pid) {
                return;
            }
        }
        stale.push(lease);
    };
    for lease in store.expired_leases(Utc::now()).unwrap_or_default() {
        consider(lease);
    }
    for lease in store.foreign_leases(owner).unwrap_or_default() {
        consider(lease);
    }
    stale
}

/// Whether a process is still running.
#[cfg(unix)]
fn process_is_alive(pid: i64) -> bool {
    if pid <= 0 {
        return false;
    }
    // Signal 0 asks whether the process exists without touching it.
    // SAFETY: kill(2) with signal 0 does not deliver anything; it only
    // reports whether the process is there.
    let sent = unsafe { libc::kill(pid as libc::pid_t, 0) };
    if sent == 0 {
        return true;
    }
    // EPERM means the process is there and belongs to somebody else.
    std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// Whether a process is still running.
#[cfg(windows)]
fn process_is_alive(pid: i64) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    if pid <= 0 || pid > u32::MAX as i64 {
        return false;
    }
    // SAFETY: the handle is checked before use and closed once.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid as u32);
        if handle.is_null() {
            return false;
        }
        let mut code = 0u32;
        let read = GetExitCodeProcess(handle, &mut code);
        CloseHandle(handle);
        read != 0 && code == STILL_ACTIVE as u32
    }
}

/// Whether a process is still running.
#[cfg(not(any(unix, windows)))]
fn process_is_alive(_pid: i64) -> bool {
    false
}

/// Recover the attempts nobody is holding.
///
/// The policy is the store's ([`BotStore::recover_leases`]): a ticket whose
/// worker was never built goes back to the queue; a ticket whose worker may
/// still be running waits for a person, with a note naming the session to
/// look at. What recovery never does is dispatch the ticket again — that is
/// the one thing that could produce a second worker.
pub fn recover_stale(store: &BotStore, owner: &str) -> Vec<Recovery> {
    let stale = stale_leases(store, owner);
    if stale.is_empty() {
        return Vec::new();
    }
    match store.recover_leases(&stale) {
        Ok(recovered) => recovered,
        Err(error) => {
            tracing::warn!(target: "nia::bot", %error, "lease: recovery failed");
            Vec::new()
        }
    }
}
