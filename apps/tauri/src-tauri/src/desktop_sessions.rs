use crate::engine::Connection;
use nia_proto::Chat;
use nia_rpc::methods;
use serde::Serialize;
use serde_json::json;
use std::time::Duration;
use tokio::sync::watch;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    id: String,
    #[serde(skip)]
    pub device_id: String,
    #[serde(skip)]
    pub config: Option<nia_proto::ChatConfig>,
    title: Option<String>,
    archived: bool,
    parent_chat_id: Option<String>,
    bot_id: Option<String>,
    updated: i64,
}

impl Session {
    pub fn accepts_transcript(&self, id: &str) -> bool {
        self.id == id && !self.archived && self.parent_chat_id.is_none() && self.bot_id.is_none()
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct SessionsSnapshot {
    pub revision: u64,
    pub sessions: Option<Vec<Session>>,
    pub error: bool,
}

pub async fn watch(connection: &Connection, snapshots: &watch::Sender<SessionsSnapshot>) {
    if receive(connection, snapshots).await.is_err() {
        snapshots.send_modify(|snapshot| {
            *snapshot = SessionsSnapshot {
                revision: snapshot.revision + 1,
                error: true,
                ..Default::default()
            };
        });
    }
    connection.rpc.closed().await;
}

async fn receive(
    connection: &Connection,
    snapshots: &watch::Sender<SessionsSnapshot>,
) -> Result<(), ()> {
    let rpc = &connection.rpc;
    let mut stream = tokio::time::timeout(
        Duration::from_secs(5),
        rpc.subscribe_checked(methods::WATCH_CHATS, json!({})),
    )
    .await
    .map_err(|_| ())?
    .map_err(|_| ())?;

    loop {
        let item = tokio::select! {
            () = rpc.closed() => return Ok(()),
            item = stream.recv() => item.ok_or(())?,
        };
        let chats: Vec<Chat> = serde_json::from_value(item).map_err(|_| ())?;
        let rows = chats
            .into_iter()
            .filter(|chat| !nia_proto::voice::is_orchestrator_chat(&chat.id))
            .map(|chat| Session {
                id: chat.id,
                device_id: chat.device_id,
                config: chat.config,
                title: chat.title,
                archived: chat.archived,
                parent_chat_id: chat.parent_chat_id,
                bot_id: chat.bot_id,
                updated: chat
                    .last_message_at
                    .unwrap_or(chat.created_at)
                    .timestamp_millis(),
            })
            .collect();
        snapshots.send_modify(|snapshot| {
            snapshot.revision += 1;
            snapshot.sessions = Some(rows);
        });
    }
}

pub async fn watch_live(
    connection: &Connection,
    snapshots: &watch::Sender<Vec<nia_proto::Session>>,
) {
    if let Ok(Ok(mut stream)) = tokio::time::timeout(
        Duration::from_secs(5),
        connection
            .rpc
            .subscribe_checked(methods::WATCH_SESSIONS, json!({})),
    )
    .await
    {
        while let Some(item) = stream.recv().await {
            if let Ok(status) = serde_json::from_value(item) {
                snapshots.send_replace(status);
            } else {
                snapshots.send_replace(Vec::new());
            }
        }
    }
    snapshots.send_replace(Vec::new());
}
