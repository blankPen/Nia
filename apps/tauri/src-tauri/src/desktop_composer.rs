use crate::desktop_engine::Monitor;
use nia_rpc::{RpcError, methods};
use serde_json::json;
use std::{sync::Arc, time::Duration};
use tauri::State;

#[tauri::command]
pub async fn load_draft(
    state: State<'_, Arc<Monitor>>,
    session_id: String,
) -> Result<String, String> {
    let files = state.draft_files()?;
    tokio::task::spawn_blocking(move || files.load(&session_id))
        .await
        .map_err(|_| "Unable to read the draft")?
        .map_err(|_| "Unable to read the draft".into())
}

#[tauri::command]
pub async fn save_draft(
    state: State<'_, Arc<Monitor>>,
    session_id: String,
    text: String,
) -> Result<(), String> {
    let files = state.draft_files()?;
    tokio::task::spawn_blocking(move || files.save(&session_id, &text))
        .await
        .map_err(|_| "Unable to save the draft")?
        .map_err(|_| "Unable to save the draft".into())
}

#[tauri::command]
pub async fn send_session_message(
    state: State<'_, Arc<Monitor>>,
    session_id: String,
    text: String,
    attachment_ids: Vec<String>,
) -> Result<(), String> {
    if text.trim().is_empty() && attachment_ids.is_empty() {
        return Err("The message is empty".into());
    }
    let connection = state.session_connection(&session_id)?;
    let files = state.draft_files()?;
    let attachments = tokio::task::spawn_blocking(move || files.load_attachments(attachment_ids))
        .await.map_err(|_| "Couldn't load the attachments")??;
    let references: Vec<_> = attachments.iter().map(|file| file.reference()).collect();
    let transfers: Vec<_> = attachments.iter().map(|file| file.transfer()).collect();
    // The engine owns the turn boundary and uses the session's saved provider
    // and working directory. A later disconnection cannot cause a replay.
    let request = connection.rpc.call(
        methods::QUEUE_MESSAGE,
        json!({
            "chatId": session_id, "text": text, "holdForTurnEnd": true,
            "attachments": references, "transfers": transfers,
        }),
    );
    match tokio::time::timeout(Duration::from_secs(10), request).await {
        Ok(Ok(_)) => Ok(()),
        Err(_) | Ok(Err(RpcError::Closed | RpcError::Transport(_))) => Err(
            "Send status is unknown. Check the conversation and waiting messages before retrying."
                .into(),
        ),
        Ok(Err(_)) => {
            Err("Nia Engine could not accept the message. Your draft is still here.".into())
        }
    }
}

#[derive(serde::Deserialize, serde::Serialize)]
pub struct LocalAgent {
    id: String,
    name: String,
    installed: bool,
    enabled: Option<bool>,
}

async fn available_agents(
    connection: &crate::engine::Connection,
) -> Result<Vec<LocalAgent>, String> {
    let agents: Vec<LocalAgent> = tokio::time::timeout(
        Duration::from_secs(8),
        connection
            .rpc
            .call_as(methods::LIST_HARNESSES, json!({ "includeRegistry": true })),
    )
    .await
    .map_err(|_| "The agent catalog did not answer")?
    .map_err(|_| "Unable to read the agent catalog")?;
    let testing = cfg!(debug_assertions) && std::env::var_os("NIA_PREVIEW_TEST_ENGINE").is_some();
    Ok(agents
        .into_iter()
        .filter(|agent| {
            agent.installed
                && if agent.id == "mock" {
                    testing
                } else {
                    agent.enabled != Some(false)
                }
        })
        .collect())
}

#[tauri::command]
pub async fn local_agents(state: State<'_, Arc<Monitor>>) -> Result<Vec<LocalAgent>, String> {
    let connection = state.connected()?;
    available_agents(&connection).await
}

#[tauri::command]
pub async fn create_local_session(
    state: State<'_, Arc<Monitor>>,
    session_id: String,
    agent_id: String,
) -> Result<(), String> {
    if uuid::Uuid::parse_str(&session_id).is_err() {
        return Err("Invalid new chat ID".into());
    }
    let connection = state.connected()?;
    if !available_agents(&connection)
        .await?
        .iter()
        .any(|agent| agent.id == agent_id)
    {
        return Err("This agent is no longer available on the preview engine".into());
    }
    let harness = nia_proto::HarnessId::from_slug(&agent_id).ok_or("Unsupported agent")?;
    let config = nia_proto::ChatConfig {
        harness,
        model: None,
        reasoning: None,
        model_options: Default::default(),
        sandbox: nia_proto::SandboxLevel::WorkspaceWrite,
        access: Default::default(),
        plan: false,
    };
    let create = connection.rpc.call(methods::MUTATE, json!({
        "op": "createChat", "chatId": session_id, "deviceId": connection.info.device_id, "config": config,
    }));
    tokio::time::timeout(Duration::from_secs(10), create)
        .await
        .map_err(|_| "The engine did not confirm creation of the chat")?
        .map_err(|_| "The engine could not create the chat")?;
    // The engine treats createChat with the same client ID as idempotent.
    // Wait until the registry actually offers that row to this window.
    state.wait_for_session(&session_id).await
}
