use crate::desktop_bots::{self, BotSnapshot};
use crate::desktop_sessions::{self, SessionsSnapshot};
use crate::drafts::DraftFiles;
use crate::engine::{Connection, PreviewProfile, Problem};
use nia_rpc::methods;
use serde::Serialize;
use serde_json::json;
use std::{
    path::PathBuf,
    sync::{Arc, OnceLock, RwLock},
    time::Duration,
};
use tauri::{App, Manager, State};
use tokio::sync::{Notify, watch};

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum Phase {
    Disabled,
    Connecting,
    Connected,
    Reconnecting,
    Unreachable,
    Incompatible,
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct EngineStatus {
    revision: u64,
    phase: Phase,
    problem: Option<Problem>,
}

pub struct Monitor {
    status: watch::Sender<EngineStatus>,
    retry: Notify,
    bots: watch::Sender<BotSnapshot>,
    sessions: watch::Sender<SessionsSnapshot>,
    pub live_sessions: watch::Sender<Vec<nia_proto::Session>>,
    connection: RwLock<Option<Arc<Connection>>>,
    drafts: OnceLock<DraftFiles>,
}

impl Monitor {
    pub fn draft_files(&self) -> Result<DraftFiles, String> {
        self.drafts
            .get()
            .cloned()
            .ok_or_else(|| "The preview profile is unavailable".into())
    }

    pub fn connected(&self) -> Result<Arc<Connection>, String> {
        self.connection
            .read()
            .unwrap()
            .clone()
            .ok_or_else(|| "Nia Engine is disconnected".into())
    }

    pub async fn wait_for_session(&self, id: &str) -> Result<(), String> {
        let mut receiver = self.sessions.subscribe();
        tokio::time::timeout(
            Duration::from_secs(5),
            receiver.wait_for(|snapshot| {
                snapshot.sessions.as_ref().is_some_and(|sessions| {
                    sessions
                        .iter()
                        .any(|session| session.accepts_transcript(id))
                })
            }),
        )
        .await
        .map_err(|_| "The engine created the chat but its session row has not arrived")?
        .map_err(|_| "The engine connection closed")?;
        Ok(())
    }

    pub fn session_context(
        &self,
        id: &str,
    ) -> Result<(Arc<Connection>, desktop_sessions::Session), String> {
        let connection = self.connection.read().unwrap();
        let snapshot = self.sessions.borrow();
        let session = snapshot
            .sessions
            .as_ref()
            .and_then(|sessions| {
                sessions
                    .iter()
                    .find(|candidate| candidate.accepts_transcript(id))
            })
            .cloned()
            .ok_or("Session is unavailable")?;
        let connection = connection.clone().ok_or("Nia Engine is disconnected")?;
        Ok((connection, session))
    }

    pub fn session_connection(&self, id: &str) -> Result<Arc<Connection>, String> {
        self.session_context(id).map(|(connection, _)| connection)
    }

    fn update(&self, phase: Phase, problem: Option<Problem>) {
        self.status.send_modify(|status| {
            *status = EngineStatus {
                revision: status.revision + 1,
                phase,
                problem,
            };
        });
    }
}

pub fn setup(app: &mut App) {
    let monitor = Arc::new(Monitor {
        status: watch::Sender::new(EngineStatus {
            revision: 0,
            phase: Phase::Disabled,
            problem: None,
        }),
        retry: Notify::new(),
        bots: watch::Sender::new(BotSnapshot::default()),
        sessions: watch::Sender::new(SessionsSnapshot::default()),
        live_sessions: watch::Sender::new(Vec::new()),
        connection: RwLock::new(None),
        drafts: OnceLock::new(),
    });
    app.manage(monitor.clone());
    let config = match configuration() {
        Ok(Some(config)) => config,
        Ok(None) => return,
        Err(problem) => {
            monitor.update(Phase::Unreachable, Some(problem));
            return;
        }
    };
    let _ = monitor.drafts.set(DraftFiles::new(config.0.data_dir()));
    tauri::async_runtime::spawn(supervise(monitor, config));
}

fn configuration() -> Result<Option<(PreviewProfile, PathBuf)>, Problem> {
    let Some(root) = std::env::var_os("NIA_PREVIEW_ROOT") else {
        return Ok(None);
    };
    let port = std::env::var("NIA_PREVIEW_PORT")
        .ok()
        .and_then(|raw| raw.parse().ok())
        .ok_or(Problem::InvalidProfile)?;
    let templates = std::env::var_os("NIA_PREVIEW_TEMPLATES").ok_or(Problem::InvalidProfile)?;
    let helper = std::env::var_os("NIA_PREVIEW_ENGINE").ok_or(Problem::MissingHelper)?;
    let profile =
        PreviewProfile::prepare(&PathBuf::from(root), "new", port, &PathBuf::from(templates))
            .map_err(|_| Problem::InvalidProfile)?;
    Ok(Some((profile, helper.into())))
}

async fn supervise(monitor: Arc<Monitor>, (profile, helper): (PreviewProfile, PathBuf)) {
    monitor.update(Phase::Connecting, None);
    loop {
        match profile.connect_or_start(&helper).await {
            Ok(connection) => {
                let connection = Arc::new(connection);
                *monitor.connection.write().unwrap() = Some(connection.clone());
                monitor.update(Phase::Connected, None);
                tokio::join!(
                    desktop_bots::watch(&connection, &monitor.bots),
                    desktop_sessions::watch(&connection, &monitor.sessions),
                    desktop_sessions::watch_live(&connection, &monitor.live_sessions),
                );
                monitor.connection.write().unwrap().take();
                monitor.bots.send_modify(|snapshot| {
                    *snapshot = BotSnapshot {
                        revision: snapshot.revision + 1,
                        ..Default::default()
                    };
                });
                monitor.sessions.send_modify(|snapshot| {
                    *snapshot = SessionsSnapshot {
                        revision: snapshot.revision + 1,
                        ..Default::default()
                    };
                });
                monitor.update(Phase::Reconnecting, None);
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
            Err(problem) => {
                let phase = match problem {
                    Problem::Incompatible | Problem::WrongWorkspace => Phase::Incompatible,
                    _ => Phase::Unreachable,
                };
                monitor.update(phase, Some(problem));
                monitor.retry.notified().await;
                monitor.update(Phase::Connecting, None);
            }
        }
    }
}

#[tauri::command]
pub async fn engine_status(
    state: State<'_, Arc<Monitor>>,
    after: Option<u64>,
) -> Result<EngineStatus, String> {
    let mut status = state.status.subscribe();
    let current = *status.borrow_and_update();
    if after == Some(current.revision) {
        let _ = tokio::time::timeout(Duration::from_secs(20), status.changed()).await;
    }
    let snapshot = *status.borrow();
    Ok(snapshot)
}

#[tauri::command]
pub fn retry_engine(state: State<'_, Arc<Monitor>>) {
    state.retry.notify_one();
}

#[tauri::command]
pub async fn bot_snapshot(
    state: State<'_, Arc<Monitor>>,
    after: Option<u64>,
) -> Result<Option<BotSnapshot>, String> {
    let mut receiver = state.bots.subscribe();
    let revision = receiver.borrow_and_update().revision;
    if after == Some(revision)
        && tokio::time::timeout(Duration::from_secs(20), receiver.changed())
            .await
            .is_err()
    {
        return Ok(None);
    }
    let snapshot = receiver.borrow().clone();
    Ok(Some(snapshot))
}

#[tauri::command]
pub async fn sessions_snapshot(
    state: State<'_, Arc<Monitor>>,
    after: Option<u64>,
) -> Result<Option<SessionsSnapshot>, String> {
    let mut receiver = state.sessions.subscribe();
    let revision = receiver.borrow_and_update().revision;
    if after == Some(revision)
        && tokio::time::timeout(Duration::from_secs(20), receiver.changed())
            .await
            .is_err()
    {
        return Ok(None);
    }
    let snapshot = receiver.borrow().clone();
    Ok(Some(snapshot))
}

#[tauri::command]
pub async fn archive_ticket(
    state: State<'_, Arc<Monitor>>,
    ticket_id: String,
    archived: bool,
) -> Result<(), String> {
    let (connection, target) = editable_ticket(&state, &ticket_id)?;
    let mut params = json!({ "ticketId": ticket_id, "archived": archived });
    if let Some(device) = target {
        params["targetDeviceId"] = device.into();
    }
    let request = connection.rpc.call(methods::ARCHIVE_TICKET, params);
    tokio::time::timeout(Duration::from_secs(10), request)
        .await
        .map_err(|_| "Archive response timed out".to_owned())?
        .map_err(|error| error.to_string())?;
    Ok(())
}

#[tauri::command]
pub async fn delete_ticket(
    state: State<'_, Arc<Monitor>>,
    ticket_id: String,
) -> Result<(), String> {
    let (connection, target) = editable_ticket(&state, &ticket_id)?;
    let mut params = json!({ "ticketId": ticket_id });
    if let Some(device) = target {
        params["targetDeviceId"] = device.into();
    }
    let request = connection.rpc.call(methods::DELETE_TICKET, params);
    tokio::time::timeout(Duration::from_secs(10), request)
        .await
        .map_err(|_| "Delete response timed out".to_owned())?
        .map_err(|error| error.to_string())?;
    Ok(())
}

/// The connection to send a ticket edit on, and the device that owns the
/// ticket's ledger when it is a mirror row synced from another device: the
/// engine forwards the call there (`targetDeviceId`).
fn editable_ticket(monitor: &Monitor, id: &str) -> Result<(Arc<Connection>, Option<String>), String> {
    let connection = monitor.connection.read().unwrap();
    let snapshot = monitor.bots.borrow();
    let target = snapshot
        .tickets
        .as_ref()
        .and_then(|tickets| tickets.iter().find(|ticket| ticket.id == id))
        .ok_or_else(|| "Ticket is unavailable".to_owned())?
        .device_id
        .clone()
        .filter(|device| !device.is_empty());
    let connection = connection
        .clone()
        .ok_or_else(|| "Nia Engine is disconnected".to_owned())?;
    Ok((connection, target))
}
