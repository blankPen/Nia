//! Which engine this app works through, and keeping it running: the one
//! place that starts, restarts and refuses engines.
//!
//! **Nia.app's beta** (the `beta` feature: this interface as the Nia app
//! itself, scripts/package-zgx-macos.sh) manages Nia.app's own engine, as
//! the shipping app does (crates/engine/src/managed.rs, through the same
//! crates/launch): the bundle's `Contents/MacOS/Nia Engine`, started
//! detached with `NIA_MANAGED_ENGINE` and the bundle as `NIA_APP`, its
//! data in `NIA_DATA_DIR` or ~/.nia (crates/cli's paths), on
//! `NIA_IPC_PORT` or 28654. One already serving that port is used as it is
//! (the shipping app's, before this one was installed). It talks to the
//! configured relay (src/auth.rs), and a development engine (port 28871,
//! ~/.nia-staging) is refused. No more devices, no other data: the same
//! engine as before the beta. When the bundle is replaced by a newer one, the
//! engine restarts into it by itself once nothing runs (crates/update
//! `SupersededRestart`, weighing the bundle's `NiaEngineVersion`).
//!
//! **Development builds** work through an engine of their own: the one at
//! `NIA_ZGX_ENGINE_PORT` (28871) with its data in `NIA_ZGX_ENGINE_DATA`
//! (~/.nia-staging), scripts/staging-app.sh's. One already serving that port
//! is used as it is; otherwise this app starts `nia-engine`
//! (`NIA_ZGX_ENGINE_BIN`, or this checkout's `target/debug/nia-engine`:
//! `cargo build -p nia --bin nia-engine` at the repository's root)
//! against the same relay as `src/auth.rs`'s, detached, so it outlives the
//! app as the shipping app's engine does.
//!
//!   NIA_ZGX_ENGINE_PORT=<n>     the engine's IPC port (28871)
//!   NIA_ZGX_ENGINE_DATA=<dir>   its data dir (~/.nia-staging)
//!   NIA_ZGX_ENGINE_BIN=<path>   the engine to start when none answers
//!   NIA_ZGX_ENGINE_HOME=<dir>   a home of its own for the engine it starts
//!                                 (HOME, CLAUDE_CONFIG_DIR, CODEX_HOME), so
//!                                 the agents' logins it reads and writes are
//!                                 that dir's, not this Mac's: for trying
//!                                 sign-ins with throwaway state
//!   NIA_ZGX_ENGINE_SPAWN=0      never start one; only use one that runs
//!
//! **A port taken by something else** (another Nia install, an unrelated
//! program) must not leave the app mute. The port asked for is a wish, not
//! a promise: the engine serves on the next free one after it and says
//! which in its data dir ({data_dir}/ipc-port, crates/launch), and the app
//! dials it there (src/engine/mod.rs). Nia's own ports are its own range
//! (28654), not the upstream Zeron's (27654), so the two apps on one
//! machine don't fight over one.
//!
//! A development build never uses the production engine by accident: ports
//! 28654 and 28655 (Nia v3's on Windows), ~/.nia (and the pre-0.2.0
//! ~/.comet-native) and, on Windows, %LOCALAPPDATA%\Nia are refused unless
//! it's asked for by name:
//!
//!   NIA_ZGX_ENGINE_PRODUCTION=1 the production engine is allowed (the real
//!                                 chats: for comparing against the shipping
//!                                 app; never sign out from it)
//!
//! A signed-out engine opens a local workspace and keeps it; signing in
//! takes a new one (the shipping app's sync switch). So once the engine's
//! session is signed in while its workspace is still local, it is stopped
//! and started again ([`needs_restart`]); a synced engine stops by itself on
//! sign-out and is started again, signed out.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The production engine's data dirs, relative to home: today's and the one
/// it was renamed from in 0.2.0.
const PRODUCTION_DATA: &[&str] = &[".nia", ".comet-native"];

/// The ports the production engine serves: Nia's, and the one Nia v3's
/// Windows install serves beside it.
const PRODUCTION_PORTS: &[u16] = &[nia_cli::DEFAULT_IPC_PORT, 28655];

/// The production engine's data dirs: [`PRODUCTION_DATA`] under home, and on
/// Windows where nia_cli puts it there (%LOCALAPPDATA%\Nia, which no
/// HOME moves).
fn production_dirs(var: &impl Fn(&str) -> Option<String>, home: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = PRODUCTION_DATA.iter().map(|dir| home.join(dir)).collect();
    if cfg!(windows) {
        let local = var("LOCALAPPDATA").map(PathBuf::from).or_else(|| var("USERPROFILE").map(|p| Path::new(&p).join("AppData").join("Local")));
        dirs.extend(local.map(|local| local.join("Nia")));
    }
    dirs
}

const DEV_PORT: u16 = 28871;
const DEV_DATA: &str = ".nia-staging";

const BETA: bool = cfg!(feature = "beta");

/// The soonest a second engine is started after the first.
const SPAWN_SPACING: Duration = Duration::from_secs(10);

#[derive(Clone)]
pub struct Config {
    pub port: u16,
    pub data_dir: PathBuf,
    bin: Option<PathBuf>,
    home: Option<PathBuf>,
    spawn: bool,
    /// What the engine syncs through: the self-hosted relay's address
    /// (`src/auth.rs`'s endpoint).
    edge: String,
    /// Nia.app's engine, managed as Nia.app manages it (the beta): its
    /// bundle's, started through crates/launch; it restarts into a newer
    /// bundle by itself.
    managed: bool,
}

/// Why no engine can be used.
pub type Refusal = String;

/// The file in an engine's data dir holding the build of the engine this
/// app started there last (`nia-engine --build-id`): an engine reporting
/// that build is one this app started.
const STARTED: &str = "zgx-started-build";

impl Config {
    /// The engine this app would start now, if it may start one.
    pub fn startable(&self) -> Option<&Path> {
        if self.spawn { self.bin.as_deref() } else { None }
    }

    /// This config's port, as the engine would serve on it: the one asked
    /// for when it's free, else the next free one after it (something else
    /// holds it: another Nia install, an unrelated program).
    pub fn port_to_serve(&self) -> Option<u16> {
        nia_launch::free_port(self.port)
    }

    /// Whether this is Nia.app's engine, which the app may always stop and
    /// start again from its bundle (no "older than the one on disk" of this
    /// app's to judge; the app stops it before a relaunch or update).
    pub fn follows_bundle(&self) -> bool {
        self.managed
    }

    /// The relay this engine syncs through, now: the launch's environment
    /// wins, then the address Settings keeps in this engine's data dir, then
    /// the one this app resolved at launch.
    ///
    /// Read when the engine starts, not before: Settings may change the
    /// address, and the engine that starts after that follows it.
    pub fn relay(&self) -> String {
        nia_cli::relay_url_for(&self.data_dir, &self.edge)
    }
}

#[cfg(test)]
impl Config {
    /// A config for a test: the port and data dir matter, the rest is
    /// empty.
    pub fn for_test(port: u16, data_dir: PathBuf) -> Self {
        Self {
            port,
            data_dir,
            bin: None,
            home: None,
            spawn: false,
            edge: String::new(),
            managed: false,
        }
    }
}

/// Which build `bin` is (`nia-engine --build-id`), if it says; an engine
/// from before build ids doesn't.
pub fn build_of(bin: &Path) -> Option<String> {
    let out = std::process::Command::new(bin)
        .arg("--build-id")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    let id = String::from_utf8(out.stdout).ok()?.trim().to_owned();
    (out.status.success() && !id.is_empty() && !id.contains(' ')).then_some(id)
}

/// The build of the engine this app last started with `config`'s data.
pub fn started_build(config: &Config) -> Option<String> {
    let id = std::fs::read_to_string(config.data_dir.join(STARTED)).ok()?;
    let id = id.trim();
    (!id.is_empty()).then(|| id.to_owned())
}

/// A development build's engine's data dir: its own, never production's.
pub fn dev_data_dir(var: impl Fn(&str) -> Option<String>, home: &Path) -> PathBuf {
    var("NIA_ZGX_ENGINE_DATA")
        .map(|dir| expand(&dir, home))
        .unwrap_or_else(|| home.join(DEV_DATA))
}

/// The data dir the engine for this launch would use, without building a
/// config: the app asks for it while it builds one (the relay's address is
/// kept there, and asking the engine for it would ask for itself).
pub fn data_dir_now() -> PathBuf {
    let var = |key: &str| std::env::var(key).ok().filter(|v: &String| !v.trim().is_empty());
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    if BETA {
        nia_cli::paths::resolve_data_dir(|key| match key {
            "HOME" => Some(home.as_os_str().to_owned()),
            key => var(key).map(Into::into),
        })
    } else {
        dev_data_dir(var, &home)
    }
}

impl Config {
    /// From the environment, for the relay's address.
    pub fn from_env(edge: &str) -> Result<Self, Refusal> {
        let var = |key: &str| std::env::var(key).ok().filter(|v: &String| !v.trim().is_empty());
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
        let exe = std::env::current_exe().ok();
        Self::from_vars(var, &home, exe.as_deref(), edge)
    }

    fn from_vars(
        var: impl Fn(&str) -> Option<String>,
        home: &Path,
        exe: Option<&Path>,
        edge: &str,
    ) -> Result<Self, Refusal> {
        if BETA {
            Self::nia_app(var, home, exe, edge)
        } else {
            Self::development(var, home, edge)
        }
    }

    /// The beta's: Nia.app's engine, resolved as Nia.app resolves it.
    fn nia_app(
        var: impl Fn(&str) -> Option<String>,
        home: &Path,
        exe: Option<&Path>,
        edge: &str,
    ) -> Result<Self, Refusal> {
        let port = nia_cli::ipc_port_from(var("NIA_IPC_PORT").as_deref());
        let data_dir = nia_cli::paths::resolve_data_dir(|key| match key {
            "HOME" => Some(home.as_os_str().to_owned()),
            key => var(key).map(Into::into),
        });
        if port == DEV_PORT {
            return Err(format!("port {DEV_PORT} is the development engine's"));
        }
        if same_dir(&data_dir, &home.join(DEV_DATA)) {
            return Err(format!("~/{DEV_DATA} is the development engine's"));
        }
        Ok(Self {
            port,
            data_dir,
            bin: exe.and_then(nia_launch::engine_executable),
            home: None,
            spawn: true,
            edge: edge.into(),
            managed: true,
        })
    }

    /// A development build's: an engine of its own, never production's.
    fn development(
        var: impl Fn(&str) -> Option<String>,
        home: &Path,
        edge: &str,
    ) -> Result<Self, Refusal> {
        let port = match var("NIA_ZGX_ENGINE_PORT") {
            Some(raw) => raw
                .trim()
                .parse()
                .map_err(|_| format!("NIA_ZGX_ENGINE_PORT `{raw}` isn't a port"))?,
            None => DEV_PORT,
        };
        let data_dir = dev_data_dir(&var, home);
        if var("NIA_ZGX_ENGINE_PRODUCTION").as_deref() != Some("1") {
            if PRODUCTION_PORTS.contains(&port) {
                return Err(format!("port {port} is the production engine's (NIA_ZGX_ENGINE_PRODUCTION=1 to use it anyway)"));
            }
            if let Some(dir) = production_dirs(&var, home).into_iter().find(|dir| same_dir(&data_dir, dir)) {
                return Err(format!("{} is the production engine's (NIA_ZGX_ENGINE_PRODUCTION=1 to use it anyway)", dir.display()));
            }
        }
        let bin = var("NIA_ZGX_ENGINE_BIN").map(|p| expand(&p, home)).or_else(|| {
            // This checkout's: apps/zgx is two below the repository's root.
            let built = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/nia-engine");
            built.exists().then_some(built)
        });
        Ok(Self {
            port,
            data_dir,
            bin,
            home: var("NIA_ZGX_ENGINE_HOME").map(|dir| expand(&dir, home)),
            spawn: var("NIA_ZGX_ENGINE_SPAWN").as_deref() != Some("0"),
            edge: edge.into(),
            managed: false,
        })
    }

    pub fn describe(&self) -> String {
        format!("port {}, data {}", self.port, self.data_dir.display())
    }
}

fn expand(path: &str, home: &Path) -> PathBuf {
    match path.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None => PathBuf::from(path),
    }
}

fn same_dir(a: &Path, b: &Path) -> bool {
    let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    canon(a) == canon(b)
}

/// Starts engines for `config`, no more often than [`SPAWN_SPACING`].
pub struct Spawner {
    last: Option<Instant>,
    said_missing: bool,
    said_held: bool,
    /// Since when another engine has held the data dir without serving:
    /// how long the app waits before saying so (see [`HELD_LIMIT`]).
    held_since: Option<Instant>,
    /// Why the engine this app needs isn't there, when it isn't and the
    /// app can't fix it by waiting: what the user is told.
    problem: Option<Problem>,
    /// What the thread that starts the engine said when it couldn't make
    /// the process (no permission, a binary of the wrong kind): the next
    /// look turns it into a problem the window says, not just a line in a
    /// terminal nobody reads.
    start_failure: Arc<Mutex<Option<String>>>,
}

/// How long another engine may hold the data dir without serving before
/// the app says so: long enough for an engine that is starting up or
/// stopping (they hold it a moment), short enough that a user waiting
/// isn't left looking at a mute window.
const HELD_LIMIT: Duration = Duration::from_secs(20);

/// Why this app has no engine, and cannot get one by waiting.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Problem {
    /// There's no engine to start: none beside the app, and none built.
    NoEngine,
    /// Another engine holds the data dir and isn't serving on it: it is
    /// this data dir's engine, but it isn't answering (an older one, or
    /// one serving on another port).
    HeldByOther,
    /// No port is free for the engine to serve on.
    NoPort,
    /// The engine's process couldn't be made: it is there, but it won't
    /// start (no permission, a binary of the wrong kind).
    StartFailed,
}

impl Problem {
    /// Which of the app's own words say this (the UI shows it, in the
    /// user's language: `engine.problem.<kind>`).
    pub fn kind(&self) -> &'static str {
        match self {
            Problem::NoEngine => "no_engine",
            Problem::HeldByOther => "held_by_other",
            Problem::NoPort => "no_port",
            Problem::StartFailed => "start_failed",
        }
    }
}

impl Spawner {
    pub fn new() -> Self {
        Self {
            last: None,
            said_missing: false,
            said_held: false,
            held_since: None,
            problem: None,
            start_failure: Arc::default(),
        }
    }

    /// Whether the last look found another engine holding the data dir.
    pub fn held(&self) -> bool {
        self.said_held
    }

    /// Why this app has no engine, when it hasn't got one and waiting
    /// won't help: what the user is told. `None` while it may still come.
    pub fn problem(&self) -> Option<Problem> {
        self.problem.clone()
    }

    /// An engine answered: whatever the last start went through is over.
    pub fn reached(&mut self) {
        self.last = None;
        self.problem = None;
        self.start_failure.lock().unwrap().take();
    }

    /// Whether an engine this app started is likely still coming up: started
    /// less than [`SPAWN_SPACING`] ago, so it's dialled again soon rather
    /// than less and less often.
    pub fn starting(&self) -> bool {
        self.last.is_some_and(|at| at.elapsed() < SPAWN_SPACING)
    }

    /// Nothing answers on the port: start an engine, if this app may and
    /// it's been long enough since the last. Whether one was started. An
    /// engine that holds the data dir without serving yet is on its way in or
    /// out: none is started beside it, and one follows once it has let go.
    pub fn start_if_due(&mut self, config: &Config) -> bool {
        if !config.spawn {
            return false;
        }
        // A start thread that couldn't make the process: the reason is the
        // user's to see, not just a line in a terminal.
        let failed = self.start_failure.lock().unwrap().take();
        if failed.is_some() {
            self.problem = Some(Problem::StartFailed);
        }
        if self.last.is_some_and(|at| at.elapsed() < SPAWN_SPACING) {
            return false;
        }
        // Another engine holds the data dir: it is this data dir's
        // engine, on its way in or out. None is started beside it (it
        // would only queue for the lock), and one follows once it has let
        // go — so this is checked before anything else.
        if nia_launch::data_dir_held(&config.data_dir) {
            if !self.said_held {
                self.said_held = true;
                eprintln!("nia-zgx: engine: another holds {} and isn't serving; waiting for it", config.data_dir.display());
            }
            // The last start's failure is over: this data dir's engine is
            // up (or on its way) and holds it.
            if self.problem == Some(Problem::StartFailed) {
                self.problem = None;
            }
            // It may still be on its way in or out: a problem only once it
            // has held the data dir for a while without answering.
            let held_since = self.held_since.get_or_insert(Instant::now());
            if held_since.elapsed() >= HELD_LIMIT {
                self.problem = Some(Problem::HeldByOther);
            }
            return false;
        }
        self.said_held = false;
        self.held_since = None;
        let Some(bin) = &config.bin else {
            if !self.said_missing {
                self.said_missing = true;
                eprintln!(
                    "nia-zgx: engine: nothing answers on {} and there's no engine to start: {}",
                    config.describe(),
                    if config.managed {
                        "this app has no Nia Engine beside it"
                    } else {
                        "build one (`cargo build -p nia --bin nia-engine` at the repository's root) \
                         or set NIA_ZGX_ENGINE_BIN"
                    }
                );
            }
            self.problem = Some(Problem::NoEngine);
            return false;
        };
        if self.problem != Some(Problem::StartFailed) {
            self.problem = None;
        }
        self.last = Some(Instant::now());
        // The port the engine will serve on: the one asked for when it's
        // free, else the next free one after it. Something else holding it
        // (another Nia install, an unrelated program) must not leave the
        // app mute: the engine serves on the next free one and says which
        // in its data dir, and the app dials it there.
        let wanted = config.port;
        let port = match config.port_to_serve() {
            Some(port) => port,
            None => {
                eprintln!(
                    "nia-zgx: engine: no free port near {} to serve on",
                    wanted
                );
                self.problem = Some(Problem::NoPort);
                self.last = None;
                return false;
            }
        };
        // Started on a thread of its own: creating the process waits for the
        // system to map (and Windows' antivirus to scan) the engine's
        // executable, a few hundred milliseconds the first time a new
        // version runs, which the window's first frame shouldn't wait for.
        let (mut config, bin) = (config.clone(), bin.clone());
        let failure = self.start_failure.clone();
        config.port = port;
        if port != wanted {
            eprintln!(
                "nia-zgx: engine: port {} is taken; starting the engine on {}",
                wanted, port
            );
        }
        let started = std::thread::Builder::new().name("engine-start".into()).spawn(move || {
            let started = if config.managed { launch(&config) } else { spawn(&config, &bin) };
            match started {
                Ok(()) => eprintln!("nia-zgx: engine: started {} ({})", bin.display(), config.describe()),
                Err(error) => {
                    eprintln!("nia-zgx: engine: {} didn't start: {error}", bin.display());
                    *failure.lock().unwrap() = Some(error.to_string());
                }
            }
        });
        if let Err(error) = started {
            eprintln!("nia-zgx: engine: couldn't start a thread to start it: {error}");
            self.problem = Some(Problem::StartFailed);
            self.last = None;
            return false;
        }
        true
    }
}

/// Nia.app's engine, started as Nia.app starts it (crates/launch).
fn launch(config: &Config) -> std::io::Result<()> {
    let exe = std::env::current_exe()?;
    let child = nia_launch::launch(
        &nia_launch::LaunchConfig {
            data_dir: config.data_dir.clone(),
            ipc_port: config.port,
            edge_url: config.edge.clone(),
            edge_token: None,
            org_id: None,
        },
        &exe,
    )?;
    nia_launch::reap(child);
    Ok(())
}

/// A development engine, detached (its own process group, no inherited
/// pipes), so this app closing leaves it running; it logs to its data dir.
fn spawn(config: &Config, bin: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(&config.data_dir)?;
    // Which build it is, kept (an engine that reports it is this app's), as
    // its reaper asks below: off this thread, since asking runs the binary.
    // Until then none is kept, so a check meanwhile reads it as not ours.
    let started = config.data_dir.join(STARTED);
    let _ = std::fs::remove_file(&started);
    let mut command = std::process::Command::new(bin);
    command
        .env("NIA_DATA_DIR", &config.data_dir)
        .env("NIA_IPC_PORT", config.port.to_string())
        .env("NIA_RELAY_URL", &config.relay())
        // Device pairing (docs/plans/2026-12-02-device-pairing.md) is the
        // identity this app starts the engine in: setup pairs this device
        // with another's code. `NIA_ZGX_PAIRING=0` starts it on the dev
        // identity instead (tests and live checks).
        .env(
            "NIA_PAIRING",
            std::env::var("NIA_ZGX_PAIRING").unwrap_or_else(|_| "1".into()),
        )
        // Not the shipping app's: no app to open from a banner.
        .env_remove("NIA_APP")
        // Nor a chat's (this app run from a Nia terminal): an engine that
        // carries a chat's origin marker lends it to everything it runs, so
        // the shipping engine's preview scan would probe its agents'
        // sign-in callbacks (Gemini CLI's OAuth ends on the first stray
        // request).
        .env_remove("NIA_ORIGIN")
        .env_remove("NIA_EDGE_TOKEN")
        .env_remove("NIA_IPC_TOKEN")
        .env_remove("NIA_IPC_TOKEN_FILE")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    if let Some(home) = &config.home {
        let (claude, codex) = (home.join(".claude"), home.join(".codex"));
        std::fs::create_dir_all(&claude)?;
        std::fs::create_dir_all(&codex)?;
        command
            .env("HOME", home)
            .env("CLAUDE_CONFIG_DIR", claude)
            .env("CODEX_HOME", codex);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let child = command.spawn()?;
    // Its build kept, then it reaped when it exits, whenever that is.
    let bin = bin.to_path_buf();
    std::thread::spawn(move || {
        if let Some(id) = build_of(&bin) {
            let _ = std::fs::write(&started, id);
        }
        let mut child = child;
        let _ = child.wait();
    });
    Ok(())
}

/// Whether the engine has to start again to follow its pairing: in a group
/// while its workspace is still the local one it opened unpaired, unless
/// this device keeps its chats local; or
/// synced while it now keeps them local.
///
/// A device with only its own identity (not yet paired) has no group to
/// sync with: it stays on the local workspace, and is never restarted for it.
pub fn needs_restart(scope: Option<&str>, paired: bool, keep_local: bool) -> bool {
    paired
        && match scope {
            Some("local") => !keep_local,
            Some("synced") => keep_local,
            _ => false,
        }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A port nothing holds: one the OS picks and hands back.
    fn free_port() -> u16 {
        std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    }

    fn config_of(vars: &[(&str, &str)], home: &Path, exe: Option<&Path>, edge: &str) -> Result<Config, Refusal> {
        let vars: Vec<(String, String)> = vars.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        Config::from_vars(
            move |key| vars.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone()),
            home,
            exe,
            edge,
        )
    }

    #[test]
    fn a_paired_device_on_a_local_workspace_restarts() {
        assert!(needs_restart(Some("local"), true, false));
        assert!(!needs_restart(Some("local"), false, false));
        assert!(!needs_restart(Some("synced"), true, false));
        assert!(!needs_restart(Some("development"), true, false));
        assert!(!needs_restart(None, true, false));
    }

    #[test]
    fn an_unpaired_device_stays_on_the_local_workspace() {
        // Only its own identity: there is no group to sync with, so the
        // engine must not be asked to start again for one (it would come
        // back local, and the app would ask again, forever).
        assert!(!needs_restart(Some("local"), false, false));
        assert!(!needs_restart(Some("synced"), false, false));
        assert!(!needs_restart(None, false, false));
    }

    #[test]
    fn keeping_chats_local_holds_a_paired_engine_local() {
        // Paired and kept local: the local workspace stays.
        assert!(!needs_restart(Some("local"), true, true));
        // Kept local after it synced: back to the local workspace.
        assert!(needs_restart(Some("synced"), true, true));
        // Unpaired, it changes nothing.
        assert!(!needs_restart(Some("local"), false, true));
        assert!(!needs_restart(Some("development"), true, true));
        assert!(!needs_restart(None, true, true));
    }

    /// A development build never touches the production engine: its port,
    /// today's data dir or the one it was renamed from.
    #[cfg(not(feature = "beta"))]
    #[test]
    fn a_development_build_refuses_the_production_engine() {
        let home = Path::new("/Users/someone");
        let edge = "https://relay.example";
        assert!(config_of(&[("NIA_ZGX_ENGINE_PORT", "28654")], home, None, edge).is_err());
        assert!(config_of(&[("NIA_ZGX_ENGINE_DATA", "~/.nia")], home, None, edge).is_err());
        assert!(config_of(&[("NIA_ZGX_ENGINE_DATA", "~/.comet-native")], home, None, edge).is_err());
        assert!(config_of(&[("NIA_ZGX_ENGINE_PORT", "28655")], home, None, edge).is_err());
        // Asked for by name, it's allowed.
        let production = config_of(&[("NIA_ZGX_ENGINE_PORT", "28655"), ("NIA_ZGX_ENGINE_DATA", "~/.nia"), ("NIA_ZGX_ENGINE_PRODUCTION", "1")], home, None, edge).unwrap();
        assert_eq!((production.port, production.data_dir.clone()), (28655, home.join(".nia")));
        // Windows' own place for it, which no HOME moves.
        if cfg!(windows) {
            let local = [("LOCALAPPDATA", r"C:\Users\someone\AppData\Local"), ("NIA_ZGX_ENGINE_DATA", r"C:\Users\someone\AppData\Local\Nia")];
            assert!(config_of(&local, home, None, edge).is_err());
            let profile = [("USERPROFILE", r"C:\Users\someone"), ("NIA_ZGX_ENGINE_DATA", r"C:\Users\someone\AppData\Local\Nia")];
            assert!(config_of(&profile, home, None, edge).is_err());
        }
        let development = config_of(&[], home, None, edge).unwrap();
        assert_eq!((development.port, development.data_dir.clone()), (DEV_PORT, home.join(DEV_DATA)));
        assert!(!development.follows_bundle());
    }

    /// The beta manages Nia.app's own engine: its port and data, the
    /// bundle's engine, production's relay; never a development build's.
    #[cfg(feature = "beta")]
    #[test]
    fn a_beta_build_manages_nia_app_s_engine() {
        let dir = crate::test_scratch::dir(std::env::temp_dir().join(format!("zgx-beta-engine-{}", std::process::id())));
        let macos = dir.join("Nia.app/Contents/MacOS");
        std::fs::create_dir_all(&macos).unwrap();
        let exe = macos.join("nia");
        std::fs::write(macos.join("Nia Engine"), "").unwrap();
        let home = Path::new("/Users/someone");
        let prod = crate::auth::default_endpoint();
        let beta = config_of(&[], home, Some(&exe), &prod.relay).unwrap();
        assert_eq!((beta.port, beta.data_dir.clone()), (28654, home.join(".nia")));
        assert_eq!(beta.startable(), Some(macos.join("Nia Engine").as_path()));
        assert_eq!(beta.edge.as_str(), prod.relay.as_str());
        assert!(beta.follows_bundle());
        // As Nia.app: NIA_DATA_DIR and NIA_IPC_PORT move it; the
        // development variables don't.
        let moved = config_of(&[("NIA_DATA_DIR", "/tmp/z"), ("NIA_IPC_PORT", "27700"), ("NIA_ZGX_ENGINE_PORT", "1")], home, Some(&exe), &prod.relay).unwrap();
        assert_eq!((moved.port, moved.data_dir), (27700, PathBuf::from("/tmp/z")));
        // Never a development build's engine.
        assert!(config_of(&[("NIA_IPC_PORT", "28871")], home, Some(&exe), &prod.relay).is_err());
        assert!(config_of(&[("NIA_DATA_DIR", "/Users/someone/.nia-staging")], home, Some(&exe), &prod.relay).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An engine holding the data dir is on its way in or out: no second one
    /// is started beside it (it would only queue for the lock), and one is
    /// started as soon as it lets go.
    #[cfg(unix)]
    #[test]
    fn no_engine_starts_while_one_holds_the_data_dir() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("engine");
        std::fs::write(&bin, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let config = Config {
            port: free_port(),
            data_dir: dir.path().join("data"),
            bin: Some(bin),
            home: None,
            spawn: true,
            edge: String::new(),
            managed: false,
        };
        std::fs::create_dir_all(&config.data_dir).unwrap();
        let lock = std::fs::File::create(config.data_dir.join("engine.lock")).unwrap();
        lock.try_lock().unwrap();
        let mut spawner = Spawner::new();
        assert!(!spawner.start_if_due(&config), "held: nothing started");
        lock.unlock().unwrap();
        assert!(spawner.start_if_due(&config), "let go: started at once");
    }

    /// A port somebody else holds (another Nia install, an unrelated
    /// program) must not stop the engine: the app asks for the next free
    /// one, so the engine starts and the app is not mute.
    #[test]
    fn a_taken_port_is_asked_for_the_next_free_one() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let taken = listener.local_addr().unwrap().port();
        let dir = tempfile::tempdir().unwrap();
        let config = Config {
            port: taken,
            data_dir: dir.path().join("data"),
            bin: None,
            home: None,
            spawn: true,
            edge: String::new(),
            managed: false,
        };
        // The port asked for is held: another one is.
        let chosen = config.port_to_serve().expect("a free port");
        assert_ne!(chosen, taken);
        assert!(nia_launch::port_free(chosen));
        // Free: the port asked for is served on.
        drop(listener);
        let free = Config { port: chosen, ..config.clone() };
        assert_eq!(free.port_to_serve(), Some(chosen));
    }

    /// The port the engine will serve on is said in its data dir, so
    /// whoever talks to it finds it there — and the app dials it there.
    #[test]
    fn the_served_port_is_where_the_engine_says_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config {
            port: 28654,
            data_dir: dir.path().to_path_buf(),
            bin: None,
            home: None,
            spawn: true,
            edge: String::new(),
            managed: false,
        };
        assert_eq!(nia_launch::served_port(&config.data_dir), None);
        nia_launch::publish_port(&config.data_dir, 28655).unwrap();
        assert_eq!(nia_launch::served_port(&config.data_dir), Some(28655));
    }

    /// An engine that can't be started (no binary beside the app) says so
    /// rather than leaving the app mute: the reason is recorded, not only
    /// printed to a terminal nobody reads.
    #[test]
    fn an_engine_that_cannot_be_started_is_said() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config {
            port: 28654,
            data_dir: dir.path().join("data"),
            bin: None,
            home: None,
            spawn: true,
            edge: String::new(),
            managed: false,
        };
        let mut spawner = Spawner::new();
        assert!(!spawner.start_if_due(&config), "nothing to start");
        assert_eq!(spawner.problem(), Some(Problem::NoEngine));
    }

    /// A start thread that couldn't make the process (no permission, a
    /// binary of the wrong kind) says so, rather than only in a terminal.
    #[test]
    fn a_start_that_could_not_make_the_process_is_said() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config {
            port: free_port(),
            data_dir: dir.path().join("data"),
            bin: Some(dir.path().join("no-such-engine")),
            home: None,
            spawn: true,
            edge: String::new(),
            managed: false,
        };
        let mut spawner = Spawner::new();
        *spawner.start_failure.lock().unwrap() = Some("permission denied".into());
        assert!(spawner.start_if_due(&config), "a start was attempted");
        assert_eq!(spawner.problem(), Some(Problem::StartFailed));
    }

    /// Another engine holds the data dir and doesn't answer: after a while
    /// the app says so instead of waiting forever. (The production callers
    /// must ask the spawner even while the lock is held for this to run.)
    #[test]
    fn a_held_data_dir_that_never_answers_is_said() {
        let dir = tempfile::tempdir().unwrap();
        let lock = std::fs::File::create(dir.path().join("engine.lock")).unwrap();
        lock.try_lock().unwrap();
        assert!(nia_launch::data_dir_held(dir.path()));
        let config = Config {
            port: free_port(),
            data_dir: dir.path().to_path_buf(),
            bin: Some(dir.path().join("no-such-engine")),
            home: None,
            spawn: true,
            edge: String::new(),
            managed: false,
        };
        let mut spawner = Spawner::new();
        spawner.held_since = Some(Instant::now() - HELD_LIMIT);
        assert!(!spawner.start_if_due(&config), "nothing is started");
        assert_eq!(spawner.problem(), Some(Problem::HeldByOther));
        drop(lock);
    }

    /// A start returns at once (the process is made on a thread of its own),
    /// and the engine it started counts as coming up until a second could
    /// be started: one start, not two, however soon it's asked again.
    #[test]
    fn a_start_returns_at_once_and_is_coming_up_until_the_next_is_due() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config {
            port: free_port(),
            data_dir: dir.path().join("data"),
            bin: Some(dir.path().join("no-such-engine")),
            home: None,
            spawn: true,
            edge: String::new(),
            managed: false,
        };
        let mut spawner = Spawner::new();
        assert!(!spawner.starting());
        let asked = Instant::now();
        assert!(spawner.start_if_due(&config));
        assert!(asked.elapsed() < Duration::from_secs(1), "not waiting for the process");
        assert!(spawner.starting());
        assert!(!spawner.start_if_due(&config), "one start per SPAWN_SPACING");
        let never = Config { spawn: false, ..config };
        assert!(!Spawner::new().start_if_due(&never));
    }

    #[test]
    fn home_relative_paths_expand() {
        let home = Path::new("/Users/someone");
        assert_eq!(expand("~/.nia-staging", home), home.join(".nia-staging"));
        assert_eq!(expand("/tmp/x", home), PathBuf::from("/tmp/x"));
    }
}
