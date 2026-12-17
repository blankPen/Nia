//! Whether the engine this app talks to is older than the one it would
//! start now, and starting it again when that's this app's to do.
//!
//! Each connection asks the engine which build it is (`EngineInfo.build`,
//! absent on engines from before build ids: unknown, so stale) and the
//! engine binary on disk which build it is (`nia-engine --build-id`).
//! They differ: the engine is stale. It's this app's own when it reports the
//! build this app last started in that data dir (manager.rs keeps it); only
//! then may this app start it again. An engine anyone else started
//! (scripts/staging-app.sh, the shipping app) is never touched.
//!
//! Shared state `engine.update`: `{ stale, ours }`. The scripts restart an
//! idle one at once and offer a stale one that's busy a quiet "Restart to
//! update" (screens/engine/update). Host action:
//!   engine.restart     stop the engine this app started and let the
//!                      supervisor start the one on disk in its place; when
//!                      chats are working, ask first and interrupt them
//!                      (src/restart_prompt.rs, src/engine/mod.rs)
//!
//! Nia.app's beta manages Nia.app's own engine (src/engine/manager.rs): no
//! staleness of this app's to judge there, and `engine.restart` may always
//! stop it (the app stops it the same way before a relaunch or after an
//! update). Instead each
//! connection asks whether the engine serves this interface (its
//! `zgx-interface-v1` capability, crates/proto): shared `engine.interface`,
//! `{ supported }`. An older engine (the stable app's from before the beta,
//! still running) can't: the scripts say so and offer to restart it, or to go
//! back to Stable (about.channel).

use std::cell::{Cell, RefCell};
use std::time::Duration;

use serde_json::json;
use zgx_desktop::WindowContext;
use zgx_script::{ScriptHost, Shared, Value};

use crate::engine::{self, manager};

/// The capability an engine serving this interface advertises
/// (crates/proto `capabilities::ZGX_INTERFACE_V1`).
const INTERFACE: &str = "zgx-interface-v1";

/// Whether an engine advertising `capabilities` serves this interface. Only
/// the beta asks: a development build's engine is whatever the checkout
/// built.
fn serves_interface(capabilities: &serde_json::Value) -> bool {
    !cfg!(feature = "beta")
        || capabilities
            .as_array()
            .is_some_and(|all| all.iter().any(|c| c.as_str() == Some(INTERFACE)))
}

/// What's known of the engine's build: stale, and whether it's this app's.
fn record(stale: bool, ours: bool) -> Value {
    Value::record([("stale", Value::Bool(stale)), ("ours", Value::Bool(ours))])
}

/// Whether an engine reporting `running` is stale against the binary's
/// `on_disk` build, and whether it's the one this app `started`.
pub fn judge(running: Option<&str>, on_disk: Option<&str>, started: Option<&str>) -> (bool, bool) {
    let stale = match on_disk {
        // (No binary to start: nothing newer to start.)
        None => false,
        Some(disk) => running != Some(disk),
    };
    let ours = running.is_some() && running == started;
    (stale, ours)
}

/// What tells one build of a binary from another without running it: its
/// path, size, modification time and inode. Unchanged, its build is the one
/// asked last.
type Stamp = (std::path::PathBuf, u64, Option<std::time::SystemTime>, u64);

fn stamp_of(bin: &std::path::Path) -> Option<Stamp> {
    let meta = std::fs::metadata(bin).ok()?;
    #[cfg(unix)]
    let inode = std::os::unix::fs::MetadataExt::ino(&meta);
    #[cfg(not(unix))]
    let inode = 0;
    Some((bin.to_path_buf(), meta.len(), meta.modified().ok(), inode))
}

thread_local! {
    /// The binary's build as last asked, by its stamp.
    static ASKED: RefCell<Option<(Stamp, Option<String>)>> = const { RefCell::new(None) };
}

/// `bin`'s build: the one asked last while the file is unchanged, else asked
/// of the binary off this thread (it runs it), the task woken by the answer.
async fn build_of(bin: std::path::PathBuf) -> Option<String> {
    let stamp = stamp_of(&bin);
    if let Some(stamp) = &stamp
        && let Some(known) = ASKED.with(|a| a.borrow().as_ref().filter(|(s, _)| s == stamp).map(|(_, id)| id.clone()))
    {
        return known;
    }
    let (tx, mut rx) = zgx::task::latest::<Option<String>>();
    std::thread::spawn(move || {
        tx.send(manager::build_of(&bin));
    });
    let id = rx.recv().await.flatten();
    if let Some(stamp) = stamp {
        ASKED.with(|a| *a.borrow_mut() = Some((stamp, id.clone())));
    }
    id
}

/// How often a connected engine's build is checked against the binary on
/// disk again (a rebuild while the app runs).
const RECHECK: Duration = Duration::from_secs(60);

thread_local! {
    /// Every window's `engine.update`, and what it says now: one checker for
    /// the process, however many windows.
    static WINDOWS: RefCell<Vec<Shared>> = const { RefCell::new(Vec::new()) };
    static SAID: Cell<(bool, bool)> = const { Cell::new((false, false)) };
    static CHECKING: Cell<bool> = const { Cell::new(false) };
    /// Every window's `engine.interface`, and what it says now.
    static INTERFACES: RefCell<Vec<Shared>> = const { RefCell::new(Vec::new()) };
    static SUPPORTED: Cell<bool> = const { Cell::new(true) };
    /// Every window's `engine.problem`, and what it says now: why this app
    /// has no engine and can't get one by waiting (an app that can't reach
    /// its engine says so, rather than being a mute window).
    static PROBLEMS: RefCell<Vec<Shared>> = const { RefCell::new(Vec::new()) };
    static PROBLEM: RefCell<Option<String>> = const { RefCell::new(None) };
    /// Whether the problem is already being watched.
    static WATCHING: Cell<bool> = const { Cell::new(false) };
}

/// `engine.problem`: `{ problem = "…" }`, or nothing when there is none.
fn problem_record(problem: Option<String>) -> Value {
    match problem {
        Some(problem) => Value::record([("problem", Value::from(problem.as_str()))]),
        None => Value::record([("problem", Value::Nil)]),
    }
}

/// Say why this app has no engine (or that it does): the reason reaches
/// the scripts, so the window can say it.
fn tell_problem(problem: Option<String>) {
    let same = PROBLEM.with(|p| p.replace(problem.clone())) == problem;
    if same {
        return;
    }
    PROBLEMS.with(|w| {
        for shared in w.borrow().iter() {
            shared.set(problem_record(problem.clone()));
        }
    });
}

fn interface_record(supported: bool) -> Value {
    Value::record([("supported", Value::Bool(supported))])
}

fn tell_interface(supported: bool) {
    if SUPPORTED.with(|s| s.replace(supported)) == supported {
        return;
    }
    if !supported {
        eprintln!("nia-zgx: engine: doesn't serve this interface ({INTERFACE}): an older engine");
    }
    INTERFACES.with(|w| {
        for shared in w.borrow().iter() {
            shared.set(interface_record(supported));
        }
    });
}

fn tell(judged: (bool, bool)) {
    SAID.with(|s| s.set(judged));
    WINDOWS.with(|w| {
        for shared in w.borrow().iter() {
            shared.set(record(judged.0, judged.1));
        }
    });
}

pub fn install(cx: &mut WindowContext, host: &ScriptHost) {
    engine::install(cx);
    let (stale, ours) = SAID.with(Cell::get);
    WINDOWS.with(|w| w.borrow_mut().push(host.shared("engine.update", record(stale, ours))));
    let supported = SUPPORTED.with(Cell::get);
    INTERFACES.with(|w| w.borrow_mut().push(host.shared("engine.interface", interface_record(supported))));
    let problem = PROBLEM.with(|p| p.borrow().clone());
    PROBLEMS.with(|w| w.borrow_mut().push(host.shared("engine.problem", problem_record(problem))));
    install_restart(host);
    watch_problem();
    if CHECKING.with(|c| c.replace(true)) {
        return;
    }
    // (Each connection's checks stop when a newer connection starts.)
    let generation = std::rc::Rc::new(std::cell::Cell::new(0u64));
    engine::get().on_connect(move |rpc| {
        let (rpc, generation) = (rpc.clone(), generation.clone());
        let mine = generation.get() + 1;
        generation.set(mine);
        engine::get().spawn(async move {
            let engine = engine::get();
            let Some(config) = engine.config() else {
                return;
            };
            let Ok(info) = rpc.call("EngineInfo", json!({})).await else {
                return;
            };
            tell_interface(serves_interface(&info["capabilities"]));
            // Nia.app's engine follows its bundle by itself.
            if config.follows_bundle() {
                return;
            }
            let running = info["build"].as_str().map(str::to_owned);
            let mut said = None::<(bool, bool)>;
            while generation.get() == mine {
                let bin = config.startable().map(std::path::Path::to_path_buf);
                let on_disk = match bin {
                    Some(bin) => build_of(bin).await,
                    None => None,
                };
                let started = manager::started_build(config);
                let judged = judge(running.as_deref(), on_disk.as_deref(), started.as_deref());
                if said != Some(judged) {
                    let (stale, ours) = judged;
                    if stale {
                        eprintln!(
                            "nia-zgx: engine: older than the one on disk ({} vs {}){}",
                            running.as_deref().unwrap_or("unknown"),
                            on_disk.as_deref().unwrap_or("?"),
                            if ours { "" } else { "; not this app's to restart" }
                        );
                    }
                    tell(judged);
                    said = Some(judged);
                }
                zgx::timer::sleep(RECHECK).await;
            }
        });
    });
}

/// Watch why this app has no engine, and say it when it changes: the
/// window shows the reason, so an app that can't reach its engine says so
/// rather than being a mute window.
fn watch_problem() {
    if WATCHING.with(|w| w.replace(true)) {
        return;
    }
    /// Gives up the watch however the task ends (its window closing), so
    /// the next window starts it again.
    struct Watching;
    impl Drop for Watching {
        fn drop(&mut self) {
            WATCHING.with(|w| w.set(false));
        }
    }
    let engine = engine::get();
    let watched = engine.clone();
    engine.spawn(async move {
        let _watching = Watching;
        loop {
            tell_problem(watched.problem().map(|problem| problem.kind().to_owned()));
            zgx::timer::sleep(PROBLEM_EVERY).await;
        }
    });
}

/// How often the engine's problem is looked at.
const PROBLEM_EVERY: Duration = Duration::from_secs(2);

fn install_restart(host: &ScriptHost) {
    crate::plugins::app_async_action(&host, "engine.restart", |_| { let allowed = crate::plugins::preview::refuse("engine.restart"); async move { allowed?;
        let engine = engine::get();
        let Some(config) = engine.config().cloned() else {
            return Err("Nia isn't available here".into());
        };
        // (Only one this app started, and only while it can start another;
        // in the beta, Nia.app's own, which its bundle's replaces.)
        if engine.current().filter(|rpc| !rpc.is_closed()).is_none() {
            return Err("offline".into());
        }
        if config.follows_bundle() {
            eprintln!("nia-zgx: engine: restarting Nia's engine");
        } else {
            eprintln!("nia-zgx: engine: starting the engine on disk in place of an older one");
        }
        // (Working chats are asked about first: a restart stops the engine,
        // which interrupts turns and bot workers; the chats stay.)
        match restart_error(engine.restart_in_place(crate::restart_prompt::confirm).await) {
            None => Ok(Value::Nil),
            Some(why) => Err(why.into()),
        }
    } });
}

/// Why `engine.restart` rejects, or nothing when the engine stopped (the
/// supervisor starts the one on disk in its place).
fn restart_error(outcome: engine::RestartOutcome) -> Option<&'static str> {
    match outcome {
        engine::RestartOutcome::Stopped => None,
        engine::RestartOutcome::Cancelled => Some("cancelled"),
        engine::RestartOutcome::Offline => Some("offline"),
        engine::RestartOutcome::NotOurs => Some("This engine wasn't started by this app."),
        engine::RestartOutcome::TimedOut => Some("the engine didn't stop"),
    }
}

#[cfg(test)]
mod tests {
    use super::judge;

    /// A restart that didn't stop the engine says why; a stopped one succeeds.
    #[test]
    fn restart_outcomes_map_to_what_the_scripts_hear() {
        use crate::engine::RestartOutcome::*;
        assert_eq!(super::restart_error(Stopped), None);
        assert_eq!(super::restart_error(Cancelled), Some("cancelled"));
        assert_eq!(super::restart_error(Offline), Some("offline"));
        assert_eq!(super::restart_error(NotOurs), Some("This engine wasn't started by this app."));
        assert_eq!(super::restart_error(TimedOut), Some("the engine didn't stop"));
    }

    /// The beta serves only an engine with the interface's capability (the
    /// stable engine from before the beta has none); a development build
    /// takes whatever its checkout built.
    #[test]
    fn the_beta_asks_for_the_interface_s_capability() {
        let with = serde_json::json!(["message-queue-v1", "zgx-interface-v1"]);
        let without = serde_json::json!(["message-queue-v1"]);
        assert!(super::serves_interface(&with));
        assert_eq!(super::serves_interface(&without), !cfg!(feature = "beta"));
        assert_eq!(super::serves_interface(&serde_json::Value::Null), !cfg!(feature = "beta"));
    }

    /// The engine's own name for it (zgx doesn't link crates/proto).
    #[test]
    fn the_capability_is_the_engine_s() {
        let proto = include_str!("../../../crates/proto/src/workspace.rs");
        assert!(proto.contains(&format!("ZGX_INTERFACE_V1: &str = \"{}\"", super::INTERFACE)));
    }

    #[test]
    fn a_binary_is_asked_again_only_once_it_changes() {
        let dir = crate::test_scratch::dir(std::env::temp_dir().join(format!("zgx-engine-stamp-{}", std::process::id())));
        let bin = dir.join("nia-engine");
        std::fs::write(&bin, b"one").unwrap();
        let first = super::stamp_of(&bin).expect("a stamp");
        assert_eq!(super::stamp_of(&bin), Some(first.clone()), "unchanged: the same stamp");
        // Rebuilt (written aside and moved in, as a build does): another.
        let next = dir.join("next");
        std::fs::write(&next, b"two, longer").unwrap();
        std::fs::rename(&next, &bin).unwrap();
        assert_ne!(super::stamp_of(&bin), Some(first), "rebuilt: a new stamp");
        assert_eq!(super::stamp_of(&dir.join("gone")), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stale_and_ours_follow_the_builds() {
        // Current, this app's.
        assert_eq!(judge(Some("a.1"), Some("a.1"), Some("a.1")), (false, true));
        // Rebuilt since it started: stale, and this app's to restart.
        assert_eq!(judge(Some("a.1"), Some("a.2"), Some("a.1")), (true, true));
        // From before build ids: unknown, so stale; never this app's.
        assert_eq!(judge(None, Some("a.2"), Some("a.1")), (true, false));
        // Someone else's engine (another build than the one this app started).
        assert_eq!(judge(Some("b.9"), Some("a.2"), Some("a.1")), (true, false));
        // No binary to start: nothing newer.
        assert_eq!(judge(Some("a.1"), None, None), (false, false));
    }
}
