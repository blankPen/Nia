use crate::{desktop_engine::Monitor, engine::Connection};
use nia_proto::workspace::capabilities;
use nia_rpc::methods;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tauri::{State, WebviewWindow};

pub struct EditorInstance(uuid::Uuid);

impl EditorInstance {
    pub fn for_window(&self, label: &str) -> String {
        format!("{}:{label}", self.0)
    }
}

impl Default for EditorInstance {
    fn default() -> Self {
        Self(uuid::Uuid::new_v4())
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueLease {
    id: String,
    lease_id: String,
    base_text_hash: String,
    text: String,
    expires_at_ms: i64,
}

#[derive(Deserialize)]
#[serde(tag = "outcome", rename_all = "camelCase")]
enum BeginReply {
    Acquired {
        #[serde(flatten)]
        fields: LeaseFields,
    },
    Locked,
    Missing,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LeaseFields {
    lease_id: String,
    base_text_hash: String,
    text: String,
    expires_at_ms: i64,
}

#[derive(Deserialize)]
#[serde(
    tag = "outcome",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum RenewReply {
    Renewed { expires_at_ms: i64 },
    Lost,
    Missing,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Finish {
    Commit { text: String },
    Cancel,
    ReleaseUnchanged,
}

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Operation {
    Move { to_index: usize },
    Remove,
    Next,
    Steer,
    Interrupt,
}

async fn call<T: serde::de::DeserializeOwned>(
    connection: &Connection,
    method: &str,
    mut params: Value,
    target: &str,
) -> Result<T, String> {
    if target != connection.info.device_id {
        params["targetDeviceId"] = json!(target);
    }
    tokio::time::timeout(
        Duration::from_secs(12),
        connection.rpc.call_as(method, params),
    )
    .await
    .map_err(|_| "The queue operation was not confirmed. Check the waiting list before retrying.")?
    .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn begin_queue_edit(
    window: WebviewWindow,
    state: State<'_, Arc<Monitor>>,
    instance: State<'_, EditorInstance>,
    chat_id: String,
    id: String,
) -> Result<QueueLease, String> {
    let (connection, session) = state.session_context(&chat_id)?;
    if !connection
        .info
        .supports(capabilities::MESSAGE_QUEUE_EDIT_LEASE_V1)
    {
        return Err("This engine does not support editing waiting messages".into());
    }
    let reply: BeginReply = call(
        &connection,
        methods::BEGIN_QUEUED_MESSAGE_EDIT,
        json!({
            "chatId":chat_id, "id":id, "editorDeviceId":connection.info.device_id,
            "editorInstanceId":instance.for_window(window.label())
        }),
        &session.device_id,
    )
    .await?;
    match reply {
        BeginReply::Acquired { fields } => Ok(QueueLease {
            id,
            lease_id: fields.lease_id,
            base_text_hash: fields.base_text_hash,
            text: fields.text,
            expires_at_ms: fields.expires_at_ms,
        }),
        BeginReply::Locked => {
            Err("This message is being edited in another window or device".into())
        }
        BeginReply::Missing => Err("This message has left the queue".into()),
    }
}

#[tauri::command]
pub async fn renew_queue_edit(
    state: State<'_, Arc<Monitor>>,
    chat_id: String,
    id: String,
    lease_id: String,
) -> Result<i64, String> {
    let (connection, session) = state.session_context(&chat_id)?;
    let reply: RenewReply = call(
        &connection,
        methods::RENEW_QUEUED_MESSAGE_EDIT,
        json!({"chatId":chat_id,"id":id,"leaseId":lease_id}),
        &session.device_id,
    )
    .await?;
    match reply {
        RenewReply::Renewed { expires_at_ms } => Ok(expires_at_ms),
        RenewReply::Lost | RenewReply::Missing => {
            Err("The queue edit lease is no longer active".into())
        }
    }
}

#[tauri::command]
pub async fn finish_queue_edit(
    state: State<'_, Arc<Monitor>>,
    chat_id: String,
    lease: QueueLease,
    action: Finish,
) -> Result<(), String> {
    let (connection, session) = state.session_context(&chat_id)?;
    let mut params = json!({"chatId":chat_id,"id":lease.id,"leaseId":lease.lease_id});
    params["action"] = match action {
        Finish::Commit { text } => {
            params["text"] = json!(text);
            params["expectedTextHash"] = json!(lease.base_text_hash);
            json!("commit")
        }
        Finish::Cancel => json!("cancel"),
        Finish::ReleaseUnchanged => json!("releaseUnchanged"),
    };
    let reply: Value = call(
        &connection,
        methods::FINISH_QUEUED_MESSAGE_EDIT,
        params,
        &session.device_id,
    )
    .await?;
    match reply["outcome"].as_str() {
        Some("committed" | "cancelled" | "released") => Ok(()),
        Some("conflict") => {
            Err("The waiting message changed elsewhere. Your text is still here.".into())
        }
        _ => Err("The edit could not be finished. Your text is still here.".into()),
    }
}

#[tauri::command]
pub async fn queue_operation(
    state: State<'_, Arc<Monitor>>,
    chat_id: String,
    id: String,
    operation: Operation,
) -> Result<(), String> {
    let (connection, session) = state.session_context(&chat_id)?;
    let mut params = json!({"chatId":chat_id,"id":id});
    let (method, reply_key) = match operation {
        Operation::Move { to_index } => {
            params["toIndex"] = json!(to_index);
            (methods::MOVE_QUEUED_MESSAGE, "changed")
        }
        Operation::Remove => (methods::REMOVE_QUEUED_MESSAGE, "removed"),
        Operation::Next | Operation::Steer => (methods::STEER_QUEUED_MESSAGE_NOW, "sent"),
        Operation::Interrupt => (methods::SEND_QUEUED_MESSAGE_NOW, "sent"),
    };
    let reply: Value = call(&connection, method, params, &session.device_id).await?;
    if reply[reply_key] != true && !matches!(operation, Operation::Move { .. }) {
        return Err("This message has already left the waiting list".into());
    }
    Ok(())
}
