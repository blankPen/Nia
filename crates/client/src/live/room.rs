//! One chat's chat2 room membership: the viewer sink (remote rows → the
//! session doc), durable local publication (own commands/queue rows → the
//! outbox → the room), debounced snapshot+cursor persistence, and the join
//! loop that NEVER gives up (the legacy one-shot join left a chat dark until
//! relaunch).
//!
//! Shape follows the engine's `EngineChatSink` / `ChatPersistence`, minus
//! host duties (checkpoint posting, command execution).

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use futures::future::BoxFuture;
use loro::VersionVector;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use nia_doc::SessionDoc;
use nia_sync::chat_client::{ChatTransport, RowImportOutcome};
use nia_sync::{
    ChatClient, ChatDocSink, ChatEvent, CheckpointFetcher, DocsStore, SyncError, UrlProvider,
};

use super::{Bearer, JOIN_RETRY_BASE, JOIN_RETRY_CAP, urls};
use crate::lock;

/// chat2 doc epoch stamped on every snapshot (pre-chat2 epochs are ignored).
pub(crate) const CHAT2_DOC_EPOCH: u32 = 2;
/// Snapshot flush cadence while rows stream in.
const SAVE_INTERVAL: Duration = Duration::from_secs(1);

/// Loaded local state for a chat (instant open).
pub(crate) struct LocalDoc {
    pub doc: SessionDoc,
    pub cursor: u64,
    /// A snapshot or outbox existed — content is on screen immediately.
    pub had_content: bool,
}

/// Restore a chat doc from disk: the chat2 snapshot (epoch ≥ 2 only — a
/// retired s2 lineage is never imported) and any unacknowledged own writes.
pub(crate) fn load_local(store: &DocsStore, chat_id: &str) -> LocalDoc {
    let raw = loro::LoroDoc::new();
    let mut cursor = 0;
    let mut had_content = false;
    match store.load_snapshot_with_cursor(chat_id) {
        Ok(Some((bytes, stored_cursor, epoch))) if epoch >= CHAT2_DOC_EPOCH => {
            match raw.import(&bytes) {
                Ok(_) => {
                    had_content = true;
                    if store.snapshot_cursor_verified(chat_id).unwrap_or(false) {
                        cursor = stored_cursor;
                    }
                }
                Err(err) => {
                    tracing::warn!(chat = %chat_id, error = %err, "chat snapshot unreadable; starting fresh")
                }
            }
        }
        Ok(_) => {}
        Err(err) => tracing::warn!(chat = %chat_id, error = %err, "chat snapshot load failed"),
    }
    if let Ok(pending) = store.pending_chat_updates(chat_id) {
        for (_, bytes) in pending {
            if raw.import(&bytes).is_ok() {
                had_content = true;
            }
        }
    }
    LocalDoc {
        doc: SessionDoc::from_doc(raw),
        cursor,
        had_content,
    }
}

/// Debounced snapshot + cursor writer (cursor sampled BEFORE export, both
/// committed in one transaction).
pub(crate) struct Persister {
    doc: Weak<SessionDoc>,
    store: Arc<DocsStore>,
    chat_id: String,
    cursor: AtomicU64,
    generation: AtomicU64,
    saved: AtomicU64,
    urgent: AtomicBool,
    write: Mutex<()>,
    wake: Arc<Notify>,
}

impl Persister {
    pub(crate) fn new(
        doc: &Arc<SessionDoc>,
        store: Arc<DocsStore>,
        chat_id: &str,
        cursor: u64,
    ) -> Arc<Self> {
        Arc::new(Self {
            doc: Arc::downgrade(doc),
            store,
            chat_id: chat_id.to_owned(),
            cursor: AtomicU64::new(cursor),
            generation: AtomicU64::new(0),
            saved: AtomicU64::new(0),
            urgent: AtomicBool::new(false),
            write: Mutex::new(()),
            wake: Arc::new(Notify::new()),
        })
    }

    pub(crate) fn start(self: &Arc<Self>, cancel: CancellationToken) {
        let weak = Arc::downgrade(self);
        let wake = self.wake.clone();
        crate::runtime::shared().spawn(async move {
            loop {
                let notified = wake.notified();
                tokio::select! {
                    _ = cancel.cancelled() => {
                        if let Some(this) = weak.upgrade() {
                            let _ = tokio::task::spawn_blocking(move || this.flush()).await;
                        }
                        return;
                    }
                    _ = notified => {}
                }
                let Some(this) = weak.upgrade() else { return };
                if !this.urgent.swap(false, Ordering::AcqRel) {
                    drop(this);
                    tokio::time::sleep(SAVE_INTERVAL).await;
                    let Some(again) = weak.upgrade() else { return };
                    let _ = tokio::task::spawn_blocking(move || again.flush()).await;
                } else {
                    let _ = tokio::task::spawn_blocking(move || this.flush()).await;
                }
            }
        });
    }

    pub(crate) fn cursor(&self) -> u64 {
        self.cursor.load(Ordering::Acquire)
    }

    pub(crate) fn applied(&self, cursor: u64, urgent: bool) {
        self.cursor.fetch_max(cursor, Ordering::AcqRel);
        self.dirty(urgent);
    }

    pub(crate) fn reset_cursor(&self, cursor: u64) {
        self.cursor.store(cursor, Ordering::Release);
        self.dirty(true);
    }

    pub(crate) fn dirty(&self, urgent: bool) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        if urgent {
            self.urgent.store(true, Ordering::Release);
        }
        self.wake.notify_one();
    }

    /// Write now if anything changed since the last save (blocking I/O).
    pub(crate) fn flush(&self) {
        let _serial = lock(&self.write);
        let generation = self.generation.load(Ordering::Acquire);
        if generation == self.saved.load(Ordering::Acquire) {
            return;
        }
        let Some(doc) = self.doc.upgrade() else {
            return;
        };
        let cursor = self.cursor();
        let bytes = match doc.export_snapshot() {
            Ok(bytes) => bytes,
            Err(err) => {
                tracing::warn!(chat = %self.chat_id, error = %err, "chat snapshot export failed");
                return;
            }
        };
        match self.store.save_verified_snapshot_with_cursor(
            &self.chat_id,
            &bytes,
            cursor,
            CHAT2_DOC_EPOCH,
        ) {
            Ok(()) => {
                self.saved.store(generation, Ordering::Release);
            }
            Err(err) => {
                tracing::warn!(chat = %self.chat_id, error = %err, "chat snapshot save failed")
            }
        }
    }
}

/// Remote bytes → the session doc; outbox hooks → the docs store.
pub(crate) struct ViewerSink {
    pub(crate) doc: Weak<SessionDoc>,
    pub(crate) store: Arc<DocsStore>,
    pub(crate) chat_id: String,
    pub(crate) persister: Arc<Persister>,
    /// Coalesced "the doc changed remotely" wake (republish).
    pub(crate) on_applied: Arc<dyn Fn() + Send + Sync>,
}

impl ViewerSink {
    fn import(&self, bytes: &[u8], cursor: u64, urgent: bool) -> RowImportOutcome {
        let Some(doc) = self.doc.upgrade() else {
            return RowImportOutcome::Applied;
        };
        match doc.import(bytes) {
            Ok(status) if status.pending.is_some() => RowImportOutcome::PendingDependencies,
            Ok(_) => {
                self.persister.applied(cursor, urgent);
                (self.on_applied)();
                RowImportOutcome::Applied
            }
            Err(err) => {
                // A poison row must not wedge the room: skip it, keep going.
                tracing::warn!(chat = %self.chat_id, error = %err, "chat row import failed; skipping");
                self.persister.applied(cursor, urgent);
                RowImportOutcome::Applied
            }
        }
    }
}

impl ChatDocSink for ViewerSink {
    fn cursor_is_verified(&self) -> bool {
        self.store
            .snapshot_cursor_verified(&self.chat_id)
            .unwrap_or(false)
    }

    fn reset_cursor(&self, cursor: u64) {
        self.persister.reset_cursor(cursor);
    }

    fn pending_updates(&self) -> Result<Vec<(String, Vec<u8>)>, String> {
        let rejected: std::collections::HashSet<String> = self
            .store
            .rejected_chat_updates(&self.chat_id)
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        Ok(self
            .store
            .pending_chat_updates(&self.chat_id)
            .map_err(|e| e.to_string())?
            .into_iter()
            .filter(|(id, bytes)| {
                !rejected.contains(id) && bytes.len() <= nia_sync::chat_client::MAX_PUSH_BYTES
            })
            .collect())
    }

    fn persist_update(&self, batch_id: &str, bytes: &[u8]) -> Result<(), String> {
        self.store
            .enqueue_chat_update(&self.chat_id, batch_id, bytes)
            .map_err(|e| e.to_string())
    }

    fn acknowledge_update(&self, batch_id: &str) -> Result<(), String> {
        // The outbox row is this send's only local copy until a save holds it. A
        // kill right after the ack would otherwise lose it from the phone's own
        // transcript, and offline there's nowhere to read it back from. So the row
        // goes only after a save, and both happen off this call: it runs under the
        // chat client's lock, and an export can commit a pending transaction whose
        // local-update hook queues a push, which takes that lock again. Until then
        // the row stays, and a restart sends it again, which the room dedupes.
        let persister = self.persister.clone();
        let store = self.store.clone();
        let chat_id = self.chat_id.clone();
        let batch_id = batch_id.to_owned();
        crate::runtime::shared().spawn_blocking(move || {
            persister.flush();
            if let Err(err) = store.acknowledge_chat_update(&chat_id, &batch_id) {
                tracing::warn!(chat = %chat_id, error = %err, "outbox retirement failed");
            }
        });
        Ok(())
    }

    fn reject_update(&self, batch_id: &str) -> Result<(), String> {
        self.store
            .reject_chat_update(&self.chat_id, batch_id)
            .map_err(|e| e.to_string())
    }

    fn apply_row(&self, bytes: &[u8], cursor: u64) -> RowImportOutcome {
        self.import(bytes, cursor, false)
    }

    fn apply_checkpoint(&self, bytes: &[u8], cursor: u64) -> Result<(), String> {
        match self.import(bytes, cursor, true) {
            RowImportOutcome::Applied => Ok(()),
            RowImportOutcome::PendingDependencies => {
                Err("checkpoint is missing causal dependencies".into())
            }
        }
    }

    fn contains_frontier(&self, frontier: &[u8]) -> bool {
        let Some(doc) = self.doc.upgrade() else {
            return false;
        };
        // An undecodable or EMPTY frontier is "not contained": fetch the
        // checkpoint (an empty-VV shortcut once left readers blank).
        match VersionVector::decode(frontier) {
            Ok(vv) if !vv.is_empty() => doc.doc().oplog_vv().includes_vv(&vv),
            _ => false,
        }
    }

    fn advance_cursor(&self, cursor: u64) {
        self.persister.applied(cursor, true);
    }

}

/// Fresh `?token=` per dial.
pub(crate) struct ChatUrl {
    pub(crate) bearer: Bearer,
    pub(crate) edge: String,
    pub(crate) chat_id: String,
    pub(crate) device_id: String,
    /// Read per dial: a chat can move to another host.
    pub(crate) host: Arc<Mutex<String>>,
}

impl UrlProvider for ChatUrl {
    fn url(&self) -> BoxFuture<'static, Result<String, SyncError>> {
        let bearer = self.bearer.clone();
        let host = lock(&self.host).clone();
        let (edge, chat, device) = (
            self.edge.clone(),
            self.chat_id.clone(),
            self.device_id.clone(),
        );
        Box::pin(async move {
            let token = bearer.get().await?;
            Ok(format!(
                "{}&hostDevice={}",
                urls::chat_ws(&edge, &chat, &token, &device),
                urls::encode(&host)
            ))
        })
    }
}

/// `GET /chat2/{id}/checkpoint` with Range resume (engine
/// `EdgeCheckpointFetcher`), plus the HTTPS rows pull/push transport.
pub(crate) struct ChatHttp {
    pub(crate) bearer: Bearer,
    pub(crate) edge: String,
    pub(crate) chat_id: String,
    pub(crate) device_id: String,
    pub(crate) host: Arc<Mutex<String>>,
}

fn http_err(err: reqwest::Error) -> SyncError {
    SyncError::WebSocket(err.to_string())
}

impl CheckpointFetcher for ChatHttp {
    fn fetch(&self) -> BoxFuture<'static, Result<Vec<u8>, SyncError>> {
        let bearer = self.bearer.clone();
        let url = urls::chat_checkpoint(&self.edge, &self.chat_id);
        Box::pin(async move {
            let mut got: Vec<u8> = Vec::new();
            let mut seen_seq: Option<String> = None;
            let mut last_failure = None;
            for _attempt in 0..4 {
                let _permit = nia_sync::budget::shared()
                    .http(nia_sync::budget::Priority::Interactive)
                    .await?;
                let token = bearer.get().await?;
                let mut request = crate::auth::http_for(&url)
                    .get(&url)
                    .bearer_auth(&token)
                    .timeout(Duration::from_secs(300));
                if !got.is_empty() {
                    request = request.header("range", format!("bytes={}-", got.len()));
                }
                let response = match request.send().await {
                    Ok(response) => response,
                    Err(err) => {
                        last_failure = Some(err.to_string());
                        continue;
                    }
                };
                let seq = response
                    .headers()
                    .get("x-chat2-checkpoint-seq")
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_owned);
                if seq.is_some() && seen_seq.is_some() && seq != seen_seq {
                    // A new checkpoint committed between attempts: restart.
                    got.clear();
                    seen_seq = seq;
                    continue;
                }
                if seq.is_some() {
                    seen_seq = seq;
                }
                match response.status().as_u16() {
                    200 => got.clear(),
                    206 => {}
                    404 => return Err(SyncError::Protocol("no checkpoint".into())),
                    code => return Err(SyncError::Protocol(format!("checkpoint HTTP {code}"))),
                }
                let mut response = response;
                loop {
                    match response.chunk().await {
                        Ok(Some(chunk)) => got.extend_from_slice(&chunk),
                        Ok(None) => return Ok(got),
                        Err(err) => {
                            last_failure = Some(err.to_string());
                            break;
                        }
                    }
                }
            }
            Err(SyncError::Protocol(format!(
                "checkpoint fetch exhausted resume attempts: {}",
                last_failure.unwrap_or_default()
            )))
        })
    }
}

impl ChatHttp {
    fn pull(&self, after: u64) -> BoxFuture<'static, Result<Vec<u8>, SyncError>> {
        let bearer = self.bearer.clone();
        let url = urls::chat_rows(&self.edge, &self.chat_id, after, &self.device_id);
        Box::pin(async move {
            let _permit = nia_sync::budget::shared()
                .http(nia_sync::budget::Priority::Interactive)
                .await?;
            let token = bearer.get().await?;
            let response = crate::auth::http_for(&url)
                .get(url)
                .bearer_auth(token)
                .timeout(Duration::from_secs(120))
                .send()
                .await
                .map_err(http_err)?;
            if !response.status().is_success() {
                return Err(SyncError::Protocol(format!(
                    "chat pull http {}",
                    response.status()
                )));
            }
            Ok(response.bytes().await.map_err(http_err)?.to_vec())
        })
    }
}

impl ChatTransport for ChatHttp {
    fn fetch_rows(&self, after: u64) -> BoxFuture<'static, Result<Vec<u8>, SyncError>> {
        self.pull(after)
    }

    fn fetch_rows_fallback(&self, after: u64) -> BoxFuture<'static, Result<Vec<u8>, SyncError>> {
        self.pull(after)
    }

    fn push(
        &self,
        batch_id: String,
        bytes: Vec<u8>,
    ) -> BoxFuture<'static, Result<String, SyncError>> {
        let bearer = self.bearer.clone();
        let url = format!(
            "{}&hostDevice={}",
            urls::chat_push(&self.edge, &self.chat_id, &batch_id, &self.device_id),
            urls::encode(&lock(&self.host))
        );
        Box::pin(async move {
            let _permit = nia_sync::budget::shared()
                .http(nia_sync::budget::Priority::Interactive)
                .await?;
            let token = bearer.get().await?;
            let response = crate::auth::http_for(&url)
                .post(url)
                .bearer_auth(token)
                .body(bytes)
                .send()
                .await
                .map_err(http_err)?;
            if !response.status().is_success() {
                return Err(SyncError::Protocol(format!(
                    "chat push http {}",
                    response.status()
                )));
            }
            response.text().await.map_err(http_err)
        })
    }

    fn fetch_tail(&self) -> BoxFuture<'static, Result<Option<Vec<u8>>, SyncError>> {
        let bearer = self.bearer.clone();
        let url = urls::chat_tail(&self.edge, &self.chat_id);
        Box::pin(async move {
            let _permit = nia_sync::budget::shared()
                .http(nia_sync::budget::Priority::Interactive)
                .await?;
            let token = bearer.get().await?;
            let response = crate::auth::http_for(&url)
                .get(url)
                .bearer_auth(token)
                .timeout(Duration::from_secs(30))
                .send()
                .await
                .map_err(http_err)?;
            if response.status().as_u16() == 404 {
                return Ok(None);
            }
            if !response.status().is_success() {
                return Err(SyncError::Protocol(format!(
                    "chat tail http {}",
                    response.status()
                )));
            }
            Ok(Some(response.bytes().await.map_err(http_err)?.to_vec()))
        })
    }
}

/// Room connection posture (feeds connectivity + the composer strip).
#[derive(Default)]
pub(crate) struct RoomStatus {
    pub connected: AtomicBool,
    /// A server state has been applied at least once (hydration).
    pub caught_up: AtomicBool,
    /// Next scheduled join attempt while the first join keeps failing.
    pub retry_at_ms: AtomicI64,
    pub last_failure: Mutex<Option<String>>,
}

/// One live chat room. Dropping it stops the client and flushes the doc.
pub(crate) struct Room {
    pub(crate) chat_id: String,
    slot: Arc<Mutex<Slot>>,
    pub(crate) status: Arc<RoomStatus>,
    pub(crate) persister: Arc<Persister>,
    cancel: CancellationToken,
    _local_updates: loro::Subscription,
    /// The device this chat's room is hosted on, for the `hostDevice` hint the
    /// dial and pushes carry. Read per dial: a chat can move to another host.
    host: Arc<Mutex<String>>,
}

#[derive(Default)]
struct Slot {
    client: Option<ChatClient>,
    /// Own updates committed before the client existed (also durable in the
    /// store's outbox; handed to the client on join — duplicates are
    /// idempotent: batch-id dedupe + Loro re-import no-op).
    unsent: Vec<(String, Vec<u8>)>,
}

pub(crate) struct RoomDeps {
    pub bearer: Bearer,
    pub edge: String,
    pub device_id: String,
    pub store: Arc<DocsStore>,
    /// Remote change landed (schedule a coalesced session refresh).
    pub on_applied: Arc<dyn Fn() + Send + Sync>,
    /// Connection posture changed (connectivity recompute).
    pub on_status: Arc<dyn Fn() + Send + Sync>,
    /// The client's lifetime: sign-out stops the room even while a view
    /// still holds its session.
    pub cancel: CancellationToken,
    /// The device this chat's room is hosted on (the `hostDevice` hint).
    pub host: String,
    /// Holds the first join until the platform has said whether there's a network.
    pub path: super::path_gate::PathGate,
    /// The group's key, when this device holds one: every payload the room
    /// carries is sealed with it, so the relay stores ciphertext only.
    pub group_key: Option<Arc<dyn nia_sync::cipher::GroupKeySource>>,
}

impl Room {
    /// Start publishing local writes and joining the room. `cursor` is the
    /// verified cursor from [`load_local`].
    pub(crate) fn start(
        doc: &Arc<SessionDoc>,
        chat_id: &str,
        cursor: u64,
        deps: RoomDeps,
    ) -> Arc<Self> {
        let persister = Persister::new(doc, deps.store.clone(), chat_id, cursor);
        let cancel = deps.cancel.child_token();
        persister.start(cancel.clone());
        let slot = Arc::new(Mutex::new(Slot::default()));
        let sink = Arc::new(ViewerSink {
            doc: Arc::downgrade(doc),
            store: deps.store.clone(),
            chat_id: chat_id.to_owned(),
            persister: persister.clone(),
            on_applied: deps.on_applied.clone(),
        });
        let host = Arc::new(Mutex::new(deps.host.clone()));

        // Own writes (commands, queue rows): durable outbox first, then the
        // live client (or the pre-join buffer).
        let publish_slot = slot.clone();
        let store = deps.store.clone();
        let publish_chat = chat_id.to_owned();
        let publish_persister = persister.clone();
        let local_updates = doc
            .doc()
            .subscribe_local_update(Box::new(move |bytes: &Vec<u8>| {
                let batch_id = crate::new_id();
                let mut slot = lock(&publish_slot);
                if let Err(err) = store.enqueue_chat_update(&publish_chat, &batch_id, bytes) {
                    tracing::warn!(chat = %publish_chat, error = %err, "outbox enqueue failed");
                }
                match &slot.client {
                    Some(client) => client.enqueue_batch(batch_id, bytes.clone()),
                    None => slot.unsent.push((batch_id, bytes.clone())),
                }
                publish_persister.dirty(false);
                true
            }));

        let room = Arc::new(Self {
            chat_id: chat_id.to_owned(),
            slot,
            status: Arc::new(RoomStatus::default()),
            persister,
            cancel,
            _local_updates: local_updates,
            host,
        });
        room.spawn_join(sink, deps);
        room
    }

    /// The chat moved to another host device (or is known to be on this one).
    pub(crate) fn set_host(&self, host: &str) {
        *lock(&self.host) = host.to_owned();
    }

    fn spawn_join(self: &Arc<Self>, sink: Arc<ViewerSink>, deps: RoomDeps) {
        let host = self.host.clone();
        let url: Arc<dyn UrlProvider> = Arc::new(ChatUrl {
            bearer: deps.bearer.clone(),
            edge: deps.edge.clone(),
            chat_id: self.chat_id.clone(),
            device_id: deps.device_id.clone(),
            host: host.clone(),
        });
        let http = Arc::new(ChatHttp {
            bearer: deps.bearer.clone(),
            edge: deps.edge.clone(),
            chat_id: self.chat_id.clone(),
            device_id: deps.device_id.clone(),
            host,
        });
        let weak = Arc::downgrade(self);
        let cancel = self.cancel.clone();
        let device_id = deps.device_id.clone();
        let on_status = deps.on_status.clone();
        let on_applied = deps.on_applied.clone();
        let path = deps.path.clone();
        crate::runtime::shared().spawn(async move {
            let mut backoff = JOIN_RETRY_BASE;
            let client = loop {
                tokio::select! {
                    _ = cancel.cancelled() => return,
                    _ = path.ready() => {}
                }
                let Some(room) = weak.upgrade() else { return };
                let cursor = room.persister.cursor();
                let status = room.status.clone();
                let room_id = room.chat_id.clone();
                drop(room);
                let attempt = ChatClient::connect_room(
                    url.clone(),
                    sink.clone(),
                    http.clone(),
                    &device_id,
                    cursor,
                    http.clone(),
                    deps.group_key.clone(),
                    // Bound to the chat: a row from another room does not
                    // open here.
                    &room_id,
                );
                let result = tokio::select! {
                    _ = cancel.cancelled() => return,
                    result = tokio::time::timeout(Duration::from_secs(60), attempt) => result,
                };
                match result {
                    Ok(Ok(client)) => {
                        status.retry_at_ms.store(0, Ordering::Release);
                        break client;
                    }
                    Ok(Err(err)) => *lock(&status.last_failure) = Some(err.to_string()),
                    Err(_) => *lock(&status.last_failure) = Some("join timed out".into()),
                }
                status.retry_at_ms.store(
                    crate::now_ms() + backoff.as_millis() as i64,
                    Ordering::Release,
                );
                on_status();
                if !super::wait_backoff(&cancel, backoff).await {
                    return;
                }
                backoff = (backoff * 2).min(JOIN_RETRY_CAP);
            };
            let mut events = client.events();
            {
                let Some(room) = weak.upgrade() else { return };
                let mut slot = lock(&room.slot);
                for (batch_id, bytes) in std::mem::take(&mut slot.unsent) {
                    client.enqueue_batch(batch_id, bytes);
                }
                slot.client = Some(client);
            }
            on_status();
            loop {
                let event = tokio::select! {
                    _ = cancel.cancelled() => return,
                    event = events.recv() => event,
                };
                let Some(room) = weak.upgrade() else { return };
                match event {
                    Ok(ChatEvent::Connected) => {
                        room.status.connected.store(true, Ordering::Release);
                        *lock(&room.status.last_failure) = None;
                        on_status();
                    }
                    Ok(ChatEvent::CaughtUp { .. }) => {
                        room.status.connected.store(true, Ordering::Release);
                        room.status.caught_up.store(true, Ordering::Release);
                        on_applied();
                        on_status();
                    }
                    Ok(ChatEvent::Disconnected) => {
                        room.status.connected.store(false, Ordering::Release);
                        on_status();
                    }
                    Ok(ChatEvent::Applied) => on_applied(),
                    Ok(_) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => on_applied(),
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                }
            }
        });
    }

    /// Liveness hint (view attached / foreground): probe or redial now.
    pub(crate) fn kick(&self) {
        if let Some(client) = &lock(&self.slot).client {
            if client.stats().connected {
                client.probe();
            } else {
                client.redial();
            }
        }
    }

    /// Fresh socket (retry delivery).
    pub(crate) fn redial(&self) {
        if let Some(client) = &lock(&self.slot).client {
            client.redial();
        }
    }

    /// The room has answered this device: its rows and any checkpoint are in, or are
    /// deferred on purpose. An HTTPS pull counts, for a network with no sockets.
    pub(crate) fn answered(&self) -> bool {
        self.status.caught_up.load(Ordering::Acquire)
            || lock(&self.slot).client.as_ref().is_some_and(ChatClient::caught_up)
    }

    pub(crate) fn connected(&self) -> bool {
        lock(&self.slot)
            .client
            .as_ref()
            .is_some_and(|c| c.stats().connected)
    }

    /// Has unacknowledged own writes (never evict / keep the room).
    pub(crate) fn has_pending_pushes(&self) -> bool {
        let slot = lock(&self.slot);
        !slot.unsent.is_empty()
            || slot
                .client
                .as_ref()
                .is_some_and(|c| c.stats().pending_pushes > 0)
    }

    pub(crate) fn retry_at_ms(&self) -> Option<i64> {
        let at = self.status.retry_at_ms.load(Ordering::Acquire);
        (at > 0).then_some(at)
    }

    /// A preview of the room's last messages, fetched while a large
    /// checkpoint downloads. Raw `SessionTail` JSON; `None` until/unless the
    /// room has a sidecar and this session is far enough behind to need one.
    #[allow(dead_code)] // session surface wiring (platform preview row)
    pub(crate) fn tail(&self) -> Option<Arc<Vec<u8>>> {
        lock(&self.slot).client.as_ref().and_then(ChatClient::tail)
    }

    pub(crate) fn flush(&self) {
        self.persister.flush();
    }
}

impl Drop for Room {
    fn drop(&mut self) {
        self.cancel.cancel();
        if let Some(client) = lock(&self.slot).client.take() {
            crate::runtime::shared().spawn(client.shutdown());
        }
        self.persister.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sink(store: Arc<DocsStore>, doc: &Arc<SessionDoc>, chat: &str) -> ViewerSink {
        ViewerSink {
            doc: Arc::downgrade(doc),
            store: store.clone(),
            chat_id: chat.into(),
            persister: Persister::new(doc, store, chat, 0),
            on_applied: Arc::new(|| {}),
        }
    }

    fn update(text: &str) -> (loro::LoroDoc, Vec<u8>) {
        let doc = loro::LoroDoc::new();
        doc.get_text("t").insert(0, text).unwrap();
        doc.commit();
        let bytes = doc.export(loro::ExportMode::all_updates()).unwrap();
        (doc, bytes)
    }

    #[test]
    fn an_ack_never_exports_the_doc_on_the_callers_thread() {
        // The client calls this under its lock. An export commits a pending
        // transaction, and its local-update hook queues a push, which takes that lock.
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(DocsStore::open(dir.path()).unwrap());
        let doc = Arc::new(SessionDoc::from_doc(loro::LoroDoc::new()));
        let sink = sink(store.clone(), &doc, "chat");
        store.enqueue_chat_update("chat", "sent", &[1]).unwrap();
        let caller = std::thread::current().id();
        let hooked_here = Arc::new(AtomicBool::new(false));
        let flag = hooked_here.clone();
        let _hook = doc.doc().subscribe_local_update(Box::new(move |_| {
            if std::thread::current().id() == caller {
                flag.store(true, Ordering::SeqCst);
            }
            true
        }));
        doc.doc().get_text("t").insert(0, "typed, not committed").unwrap();
        sink.persister.dirty(false);
        sink.acknowledge_update("sent").unwrap();
        assert!(!hooked_here.load(Ordering::SeqCst), "exported under the caller's lock");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !store.pending_chat_updates("chat").unwrap().is_empty() {
            assert!(std::time::Instant::now() < deadline, "the outbox row was never retired");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

}
