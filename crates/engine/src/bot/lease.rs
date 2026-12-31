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
    recover_stale_while(store, owner, |_| false)
}

/// Recover the stale attempts nobody is holding, except those whose worker
/// session is still alive.
///
/// A lease can run out while its worker is still running: the watcher fell
/// behind the journal broadcast and missed its heartbeats. Recovering that
/// attempt would release the lease under a live worker and park the ticket
/// on an owner question ("is this session still running?") that nobody can
/// answer. `still_running` lets the caller (which has the sessions engine)
/// say the session is alive; such a lease is renewed instead, and the watcher
/// picks it up again on its next heartbeat.
pub fn recover_stale_while(
    store: &BotStore,
    owner: &str,
    still_running: impl Fn(&DispatchLease) -> bool,
) -> Vec<Recovery> {
    let stale = stale_leases(store, owner);
    if stale.is_empty() {
        return Vec::new();
    }
    let mut to_recover = Vec::new();
    for lease in stale {
        if lease.owner == owner
            && still_running(&lease)
            && matches!(store.heartbeat(&lease.attempt_key, LEASE), Ok(true))
        {
            tracing::info!(
                target: "nia::bot",
                ticket = %lease.ticket_id,
                attempt = %lease.attempt_key,
                "lease: renewed for a worker session that is still running"
            );
            crate::activity::info("bot", "lease.renewed", format!("执行租约 {} 对应的会话仍在运行，已续期", lease.ticket_id))
                .trace(super::dispatch::ticket_trace(store, &lease.ticket_id))
                .ticket(lease.ticket_id.clone())
                .chat(lease.worker_chat_id.clone().unwrap_or_default())
                .data(serde_json::json!({"attemptKey": lease.attempt_key, "owner": lease.owner}))
                .emit();
            continue;
        }
        to_recover.push(lease);
    }
    if to_recover.is_empty() {
        return Vec::new();
    }
    match store.recover_leases(&to_recover) {
        Ok(recovered) => {
            for recovery in &recovered {
                match recovery {
                    Recovery::Requeued { ticket_id, attempt } => {
                        crate::activity::warn("bot", "lease.recovered", format!("工单 {ticket_id} 的执行器未启动，已放回队列（第 {attempt} 次尝试）"))
                            .trace(super::dispatch::ticket_trace(store, ticket_id))
                            .ticket(ticket_id.clone())
                            .data(serde_json::json!({"outcome": "requeued", "attempt": attempt}))
                            .emit();
                    }
                    Recovery::Waiting { ticket_id, attempt, chat_id } => {
                        let mut waiting = crate::activity::warn("bot", "lease.recovered", format!("工单 {ticket_id} 的执行会话可能仍在运行，标记为等待人工（第 {attempt} 次尝试）"))
                            .trace(super::dispatch::ticket_trace(store, ticket_id))
                            .ticket(ticket_id.clone())
                            .data(serde_json::json!({"outcome": "waiting", "attempt": attempt}));
                        if let Some(chat) = chat_id {
                            waiting = waiting.chat(chat.clone());
                        }
                        waiting.emit();
                    }
                }
            }
            recovered
        }
        Err(error) => {
            tracing::warn!(target: "nia::bot", %error, "lease: recovery failed");
            crate::activity::error("bot", "lease.recover_failed", "执行租约恢复失败")
                .ok(false)
                .error(error.to_string())
                .emit();
            Vec::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nia_bot::{Bot, BotPolicy, CheckoutMode, NewTicket, ProjectBinding};
    use nia_proto::HarnessId;

    fn store_with_ticket() -> (BotStore, String) {
        let store = BotStore::open_in_memory().unwrap();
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
                completion_policy: Default::default(),
            })
            .unwrap();
        (store, ticket.id)
    }

    fn expired_lease(store: &BotStore, ticket_id: &str, owner: &str) -> DispatchLease {
        let lease = store
            .claim_ticket(ticket_id, "evt", owner, Duration::from_secs(0))
            .unwrap()
            .expect("claim");
        store
            .attach_worker(&lease.attempt_key, "chat_1", Duration::from_secs(0))
            .unwrap();
        std::thread::sleep(Duration::from_millis(1100));
        lease
    }

    #[test]
    fn a_stale_lease_whose_worker_is_still_running_is_renewed() {
        let (store, ticket_id) = store_with_ticket();
        let lease = expired_lease(&store, &ticket_id, "engine_1");
        assert!(
            stale_leases(&store, "engine_1")
                .iter()
                .any(|stale| stale.attempt_key == lease.attempt_key),
            "the lease ran out"
        );

        let recovered = recover_stale_while(&store, "engine_1", |lease| {
            lease.worker_chat_id.as_deref() == Some("chat_1")
        });
        assert!(recovered.is_empty(), "a live worker is not recovered: {recovered:?}");
        let ticket = store.ticket(&ticket_id).unwrap().unwrap();
        assert_eq!(ticket.status, nia_proto::bot::TicketStatus::Running);
        assert!(ticket.need.is_none(), "no owner question is parked on the ticket");
        assert!(
            stale_leases(&store, "engine_1")
                .iter()
                .all(|stale| stale.attempt_key != lease.attempt_key),
            "the renewed lease is alive again"
        );
    }

    #[test]
    fn a_stale_lease_without_a_live_worker_still_waits_for_a_person() {
        let (store, ticket_id) = store_with_ticket();
        let lease = expired_lease(&store, &ticket_id, "engine_1");
        let recovered = recover_stale_while(&store, "engine_1", |_| false);
        assert_eq!(
            recovered,
            vec![Recovery::Waiting {
                ticket_id: ticket_id.clone(),
                attempt: 1,
                chat_id: Some("chat_1".into()),
            }]
        );
        let ticket = store.ticket(&ticket_id).unwrap().unwrap();
        assert_eq!(ticket.status, nia_proto::bot::TicketStatus::Waiting);
        assert!(ticket.need.is_some());
        assert!(
            stale_leases(&store, "engine_1")
                .iter()
                .all(|stale| stale.attempt_key != lease.attempt_key)
        );
    }
}
