//! Attachment bytes pushed over the peer link, and the waiting-message view.
//!
//! A send with `pending://` refs writes its command at once; the bytes follow
//! over the relay link (`UploadChunk` / `UploadCommit`). A host holding a
//! message whose bytes aren't on its disk yet waits for the transfer instead
//! of running without its attachments.

use nia_doc::{SessionCommandPayload, SessionCommandStatus};
use nia_proto::WaitingMessage;

use super::{DocHost, EngineError};

impl DocHost {
    /// A chat's messages not yet taken by its agent: unresolved runs and steers
    /// in its doc.
    pub fn waiting_messages(&self, chat_id: &str) -> Result<Vec<WaitingMessage>, EngineError> {
        let handle = self.open(chat_id)?;
        let pending: Vec<_> = handle
            .doc
            .read_commands()?
            .into_iter()
            .filter(|c| c.status == SessionCommandStatus::Pending)
            .collect();
        // (Read on every change to the chat while it's open: the
        // transcript's ids only when a command waits, and shared, not
        // copied. A long chat's every entry was copied here per commit.)
        let landed: std::collections::HashSet<String> = if pending.is_empty() {
            Default::default()
        } else {
            handle
                .doc
                .read_entries_shared()
                .unwrap_or_default()
                .iter()
                .map(|entry| entry.id.clone())
                .collect()
        };
        let waiting: Vec<WaitingMessage> = pending
            .into_iter()
            .filter_map(|c| {
                let (message_id, prompt) = match &c.payload {
                    SessionCommandPayload::Run {
                        request,
                        message_id,
                    } => (Some(message_id.clone()), request.prompt.clone()),
                    SessionCommandPayload::Steer { prompt, message_id } => {
                        (message_id.clone(), prompt.clone())
                    }
                    _ => return None,
                };
                if message_id.as_ref().is_some_and(|id| landed.contains(id)) {
                    return None;
                }
                Some(WaitingMessage {
                    expires_at: Some(c.effective_expiry()),
                    id: c.id,
                    chat_id: chat_id.to_string(),
                    message_id,
                    prompt,
                    issued_by: c.issued_by,
                    sent_at: c.issued_at,
                    held: false,
                    failure: None,
                })
            })
            .collect();
        Ok(waiting)
    }

    /// [`Self::waiting_messages`], again on every change to the chat's doc.
    pub fn watch_waiting_messages(
        &self,
        chat_id: &str,
    ) -> Result<tokio::sync::watch::Receiver<u64>, EngineError> {
        let handle = self.open(chat_id)?;
        Ok(handle.changes.clone())
    }

    /// A row's bytes over the peer link, once the row is in the chat.
    pub(super) fn spawn_row_transfers(
        &self,
        chat_id: &str,
        transfers: Vec<crate::uploads::AttachmentTransfer>,
    ) {
        if transfers.is_empty() {
            return;
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let host = self.clone();
        let chat = chat_id.to_string();
        self.spawn_worker_on(&runtime, async move {
            if host.remote_host_for(&chat).is_some() {
                host.deliver_attachments(&chat, &transfers).await;
            }
        });
    }
}
