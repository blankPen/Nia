use crate::{desktop_engine::Monitor, drafts::DraftFiles, engine::Connection};
use base64::{Engine, engine::general_purpose::STANDARD};
use nia_rpc::methods;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::HashMap, sync::{Arc, Mutex}, time::Duration};
use tauri::{State, ipc::{InvokeBody, Request}};
use tokio::sync::Mutex as AsyncMutex;

const MAX_BYTES: usize = 24 * 1024 * 1024;
const CHUNK_BYTES: usize = 48 * 1024;

#[derive(Clone, Deserialize, Serialize)]
pub struct Attachment {
    id: String,
    name: String,
    size: usize,
}

#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct AttachmentLabel {
    name: String,
    image: bool,
}

impl From<&str> for AttachmentLabel {
    fn from(path: &str) -> Self {
        use nia_proto::attachment_mentions::{attachment_display_name, is_image_path};
        let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
        let name = if path.starts_with("pending://") { name } else { attachment_display_name(name) };
        Self { name: name.to_owned(), image: is_image_path(path) }
    }
}

pub fn split_trailer(text: &str) -> (&str, Vec<&str>) {
    const TRAILER: &str = "\n\nAttached images (local files — open them to view):\n";
    let Some((body, trailer)) = text.rsplit_once(TRAILER) else { return (text, Vec::new()) };
    let paths = trailer.lines().map(|line| {
        let path = line.strip_prefix("- ")?;
        let bytes = path.as_bytes();
        (path.starts_with('/') || path.starts_with("pending://") || path.starts_with("\\\\")
            || matches!(bytes, [drive, b':', b'\\' | b'/', ..] if drive.is_ascii_alphabetic()))
            .then_some(path)
    }).collect::<Option<Vec<_>>>();
    match paths {
        Some(paths) if !paths.is_empty() => (match body {
            "See the attached image(s)." | "See the attached file(s)." => "",
            _ => body,
        }, paths),
        _ => (text, Vec::new()),
    }
}

#[derive(Default)]
pub struct Uploads(Mutex<HashMap<String, Arc<AsyncMutex<Upload>>>>);

struct Upload {
    file: Attachment,
    received: usize,
    next: usize,
    committed: bool,
}

impl Uploads {
    fn get(&self, id: &str) -> Result<Arc<AsyncMutex<Upload>>, String> {
        self.0.lock().unwrap().get(id).cloned().ok_or("This attachment upload ended".into())
    }
}

#[tauri::command]
pub fn start_attachment_upload(
    monitor: State<'_, Arc<Monitor>>,
    uploads: State<'_, Uploads>,
    name: String,
    size: usize,
) -> Result<Attachment, String> {
    if size > MAX_BYTES { return Err("Attachments can be up to 24 MB".into()) }
    monitor.connected()?;
    let name = name.rsplit(['/', '\\']).next().unwrap_or_default().chars().take(255)
        .map(|ch| if ch.is_control() { '_' } else { ch }).collect::<String>();
    let name = if name.trim().is_empty() { "attachment".into() } else { name };
    let file = Attachment { id: uuid::Uuid::new_v4().simple().to_string(), name, size };
    uploads.0.lock().unwrap().insert(file.id.clone(), Arc::new(AsyncMutex::new(Upload {
        file: file.clone(), received: 0, next: 0, committed: false,
    })));
    Ok(file)
}

#[tauri::command]
pub async fn append_attachment_upload(
    monitor: State<'_, Arc<Monitor>>,
    uploads: State<'_, Uploads>,
    request: Request<'_>,
) -> Result<(), String> {
    let id = request.headers().get("x-nia-upload-id").and_then(|value| value.to_str().ok())
        .ok_or("Missing attachment upload ID")?;
    let InvokeBody::Raw(bytes) = request.body() else { return Err("Expected attachment bytes".into()) };
    let upload = uploads.get(id)?;
    let mut upload = upload.lock().await;
    let remaining = upload.file.size - upload.received;
    if upload.committed || (upload.next > 0 && remaining == 0) || bytes.len() != remaining.min(CHUNK_BYTES) {
        return Err("Invalid attachment chunk size".into());
    }
    let connection = monitor.connected()?;
    upload_rpc(&connection, methods::UPLOAD_CHUNK, json!({
        "uploadId": id, "seq": upload.next, "data": STANDARD.encode(bytes),
    })).await?;
    upload.received += bytes.len();
    upload.next += 1;
    Ok(())
}

#[tauri::command]
pub async fn finish_attachment_upload(
    monitor: State<'_, Arc<Monitor>>,
    uploads: State<'_, Uploads>,
    id: String,
) -> Result<(), String> {
    let upload = uploads.get(&id)?;
    let mut upload = upload.lock().await;
    if upload.next == 0 || upload.received != upload.file.size {
        return Err("The attachment is not fully uploaded".into());
    }
    if !upload.committed {
        let connection = monitor.connected()?;
        upload_rpc(&connection, methods::UPLOAD_COMMIT, json!({"uploadId": id, "fileName": upload.file.name})).await?;
        upload.committed = true;
    }
    let index = monitor.draft_files()?.attachment_index();
    let file = upload.file.clone();
    tokio::task::spawn_blocking(move || index.save_attachment(&file))
        .await.map_err(|_| "Couldn't save the attachment")??;
    uploads.0.lock().unwrap().remove(&id);
    Ok(())
}

#[tauri::command]
pub fn cancel_attachment_upload(uploads: State<'_, Uploads>, id: String) {
    uploads.0.lock().unwrap().remove(&id);
}

async fn upload_rpc(connection: &Connection, method: &str, params: Value) -> Result<(), String> {
    tokio::time::timeout(Duration::from_secs(12), connection.rpc.call(method, params))
        .await.map_err(|_| "The engine did not confirm the attachment upload")?
        .map_err(|_| "The engine could not store the attachment")?;
    Ok(())
}

impl DraftFiles {
    fn save_attachment(&self, file: &Attachment) -> Result<(), String> {
        self.ensure_directory().map_err(|_| "Couldn't save the attachment")?;
        let value = serde_json::to_string(file).map_err(|_| "Couldn't save the attachment")?;
        self.save(&file.id, &value).map_err(|_| "Couldn't save the attachment".into())
    }

    pub fn load_attachments(&self, ids: Vec<String>) -> Result<Vec<Attachment>, String> {
        if ids.is_empty() { return Ok(Vec::new()) }
        let records = self.attachment_index().read().map_err(|_| "Couldn't load the attachments")?;
        ids.into_iter().map(|id| {
            records.get(&id).and_then(|value| serde_json::from_str::<Attachment>(value).ok())
                .filter(|file| file.id == id).ok_or_else(|| "An attachment is not available. Attach it again.".into())
        }).collect()
    }
}

impl Attachment {
    pub fn reference(&self) -> String { format!("pending://{}/{}", self.id, self.name) }
    pub fn transfer(&self) -> Value { json!({"uploadId": self.id, "fileName": self.name}) }
}
