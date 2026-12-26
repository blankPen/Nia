//! Explicit, isolated development profiles. Never infer a production install.
use nia_proto::workspace::{EngineInfo, WorkspaceScope, capabilities};
use nia_rpc::{RpcClient, ipc_auth, methods};
use serde_json::json;

use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::Duration;

// Shipping, staging and the ZGX development installation's default ports.
const EXISTING_INSTALL_PORTS: [u16; 3] = [28654, 28655, 28871];

#[derive(Debug, Clone)]
pub struct PreviewProfile {
    data: PathBuf,
    preferred: u16,
}

impl PreviewProfile {
    pub fn prepare(root: &Path, side: &str, preferred: u16, templates: &Path) -> io::Result<Self> {
        let fallback = preferred..=preferred.saturating_add(nia_launch::PORT_SEARCH);
        if !root.is_absolute()
            || !matches!(side, "old" | "new")
            || preferred < 1024
            || EXISTING_INSTALL_PORTS
                .iter()
                .any(|port| fallback.contains(port))
        {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "invalid preview profile",
            ));
        }
        let base = root.join(side);
        ensure_directory(&base)?;
        let data = base.join("data");
        ensure_directory(&data)?;
        let profile = Self { data, preferred };
        let dest = profile.templates();
        if templates.canonicalize()?.starts_with(base.canonicalize()?) {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "templates inside preview",
            ));
        }
        seed(templates, &dest)?;
        Ok(profile)
    }

    pub fn data_dir(&self) -> &Path {
        &self.data
    }
    pub fn templates(&self) -> PathBuf {
        self.data.join("templates")
    }
}

fn ensure_directory(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    if !dir.symlink_metadata()?.is_dir() {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "expected private directory",
        ));
    }
    Ok(())
}

fn seed(source: &Path, dest: &Path) -> io::Result<()> {
    ensure_directory(dest)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let target = dest.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            seed(&entry.path(), &target)?;
        } else if kind.is_file() {
            match fs::File::create_new(&target) {
                Ok(mut file) => {
                    io::copy(&mut fs::File::open(entry.path())?, &mut file)?;
                }
                Err(e)
                    if e.kind() == ErrorKind::AlreadyExists
                        && target.symlink_metadata()?.is_file() => {}
                Err(e) => return Err(e),
            }
        } else {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "unsupported template entry",
            ));
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Problem {
    MissingHelper,
    StartFailed,
    Unreachable,
    Incompatible,
    WrongWorkspace,
    InvalidProfile,
}

pub struct Connection {
    pub port: u16,
    pub info: EngineInfo,
    pub rpc: RpcClient,
}

impl PreviewProfile {
    pub async fn connect_or_start(&self, helper: &Path) -> Result<Connection, Problem> {
        // Serialize concurrent launch attempts in this profile, across processes.
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.data.join("preview-launch.lock"))
            .map_err(|_| Problem::InvalidProfile)?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(12);
        let mut child = None;
        let result = loop {
            match self.connect().await {
                Ok(connection) => break Ok(connection),
                Err(Problem::Unreachable) => {}
                Err(error) => break Err(error),
            }
            if let Some(ref mut process) = child {
                let process: &mut Child = process;
                if !matches!(process.try_wait(), Ok(None)) {
                    break Err(Problem::StartFailed);
                }
            } else if !nia_launch::data_dir_held(&self.data) && lock.try_lock().is_ok() {
                // The other launcher might have finished between the previous check and the lock.
                if !nia_launch::data_dir_held(&self.data) {
                    match self.start(helper) {
                        Ok(process) => child = Some(process),
                        Err(error) => break Err(error),
                    }
                } else {
                    let _ = lock.unlock();
                }
            }
            if tokio::time::Instant::now() >= deadline {
                break Err(Problem::Unreachable);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        if let Some(child) = child {
            nia_launch::reap(child);
        }
        result
    }

    pub async fn connect(&self) -> Result<Connection, Problem> {
        if !nia_launch::data_dir_held(&self.data) {
            return Err(Problem::Unreachable);
        }
        let port = nia_launch::served_port(&self.data)
            .filter(|port| *port >= 1024 && !EXISTING_INSTALL_PORTS.contains(port))
            .ok_or(Problem::Unreachable)?;
        let token = ipc_auth::read_token(&ipc_auth::token_path(&self.data))
            .map_err(|_| Problem::InvalidProfile)?
            .ok_or(Problem::Unreachable)?;
        let handshake = async {
            let rpc = nia_rpc::connect_ws(&format!("ws://127.0.0.1:{port}"), Some(&token))
                .await
                .map_err(|_| Problem::Unreachable)?;
            let info: EngineInfo = rpc
                .call_as(methods::ENGINE_INFO, json!({}))
                .await
                .map_err(|_| Problem::Incompatible)?;
            if info.workspace_scope != WorkspaceScope::Development || info.device_id.is_empty() {
                return Err(Problem::WrongWorkspace);
            }
            if !info.supports(capabilities::ZGX_INTERFACE_V1) {
                return Err(Problem::Incompatible);
            }
            rpc.call(methods::ENGINE_READY, json!({}))
                .await
                .map_err(|_| Problem::Unreachable)?;
            Ok(Connection { port, info, rpc })
        };
        tokio::time::timeout(Duration::from_secs(2), handshake)
            .await
            .unwrap_or(Err(Problem::Unreachable))
    }

    fn start(&self, helper: &Path) -> Result<Child, Problem> {
        if !helper.is_absolute() || !helper.is_file() {
            return Err(Problem::MissingHelper);
        }
        let profile_home = self.data.join("home");
        ensure_directory(&profile_home).map_err(|_| Problem::InvalidProfile)?;
        let mut process = Command::new(helper);
        process.env_clear();
        for name in [
            "PATH",
            "TMPDIR",
            "TEMP",
            "TMP",
            "SystemRoot",
            "LANG",
            "LC_ALL",
        ] {
            if let Some(value) = std::env::var_os(name) {
                process.env(name, value);
            }
        }
        process
            .env("HOME", &profile_home)
            .env("USERPROFILE", &profile_home)
            .env("APPDATA", &profile_home)
            .env("LOCALAPPDATA", &profile_home)
            .env("NIA_DATA_DIR", &self.data)
            .env("NIA_IPC_PORT", self.preferred.to_string())
            .env("NIA_PAIRING", "0")
            .env("NIA_RELAY_URL", "http://127.0.0.1:1")
            .env("NIA_DISABLE_ERROR_REPORTING", "1");
        nia_launch::spawn_detached(&mut process).map_err(|_| Problem::StartFailed)
    }
}
