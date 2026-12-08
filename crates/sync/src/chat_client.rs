//! ChatClient — WebSocket transport for chat2 rooms (docs/chat2-sync.md C1):
//! hello/state handshake with client-side checkpoint precision, cursor-based
//! row backfill, push/ack with a pending-unacked queue, opaque presence
//! relay, probe/redial liveness, and reconnect with exponential backoff.
//!
//! The client owns no CRDT semantics: update bytes flow through a
//! [`ChatDocSink`] the engine implements over its `ChatDocHandle` (import +
//! persist doc AND cursor in one transaction — the C2 rule). Wire frames are
//! the binary chat2 codec ([`crate::chat_frames`]), byte-compatible with
//! `relay/src/chat-frames.ts`.
//!
//! Liveness discipline is inherited from `registry.rs` and its incidents:
//! transport pings prove nothing about the DO; room health is judged only by
//! protocol frames with probe deadlines.

use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use futures::future::BoxFuture;
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio_tungstenite::tungstenite::Message as WsMessage;

use crate::chat_frames::{self as wire, frame_type};
use crate::cipher::GroupKeySource;
use crate::types::{StaticUrl, SyncError, UrlProvider};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const HELLO_DEADLINE: Duration = Duration::from_secs(15);
/// Backfill after hello must complete (rowsDone) within this deadline —
/// post-strip rooms are KB-scale, so this is generous even at 1.2 Mbps.
const BACKFILL_DEADLINE: Duration = Duration::from_secs(120);
/// Pages one catch-up/refresh may fetch before it treats the stream as
/// stuck (a page always takes at least one row on current relays).
const MAX_BACKFILL_PAGES: u32 = 256;
const PROBE_DEADLINE: Duration = Duration::from_secs(10);
const BACKOFF_BASE: Duration = Duration::from_millis(250);
/// Worst-case dark window after the network returns (event wakes usually
/// beat this; the cap only matters when every event path missed).
const BACKOFF_CAP: Duration = Duration::from_secs(16);
/// A joined session must survive this long before a disconnect resets the
/// backoff to base (see registry.rs STABLE_RESET — same connect-and-die
/// hot-loop rationale).
const STABLE_RESET: Duration = Duration::from_secs(30);
/// Safety re-check cadence while parked on "OS says offline" — a stuck or
/// wrong path monitor degrades to slow polling, never to silence.
const OFFLINE_PARK_RECHECK: Duration = Duration::from_secs(30);
/// Quiet-room probe cadence default (matches the registry's). A chat room's
/// probe is one frame on an open socket and carries the room's head seq; a
/// minute of silence is enough to tell a live-but-quiet room from a dead one.
const PROBE_QUIET_DEFAULT: Duration = Duration::from_secs(60);
/// A checkpoint fetch that hasn't finished by now is treated as a dead link
/// and the session redials (the fetch itself is Range-resumable, so a retry
/// picks up where the bytes stopped). Sized for MAX_CHECKPOINT_BYTES over
/// the 1.2 Mbps links this design exists for.
const CHECKPOINT_FETCH_DEADLINE: Duration = Duration::from_secs(300);
/// Re-push cadence after a `quota` rejection (server window is 60 s; pending
/// batches must not wait for the next enqueue/probe to retry). Each further
/// rejection doubles it, up to [`QUOTA_WINDOW`].
const QUOTA_RETRY: Duration = Duration::from_secs(5);
/// The relay's quota window (`relay/src/chat-room.ts` `QUOTA_WINDOW_MS`). The
/// server counts rejected pushes too, so retrying faster than this can keep
/// the window permanently exhausted — the retry clock backs off to it.
const QUOTA_WINDOW: Duration = Duration::from_secs(60);
/// A catch-up whose checkpoint is at least this big also fetches the room's
/// tail sidecar (last 64 messages): a reader can paint the visible end of the
/// conversation while the full history downloads.
const TAIL_PREVIEW_MIN: u64 = 1024 * 1024;
/// Client-side push cap: the DO's per-row cap (`chat-log.ts MAX_ROW_BYTES`,
/// 1 MiB) minus frame-overhead headroom. The headroom matters: the runtime
/// closes WS messages at 1 MiB BEFORE the DO runs, so a payload within a
/// frame-header's width of the row cap would die with no error frame (and no
/// batchId to retire) — the silent replay-forever wedge, again. Enforced at
/// enqueue: a batch the server can never accept must not enter the replay
/// queue.
pub const MAX_PUSH_BYTES: usize = 1024 * 1024 - 4096;

/// How many unreadable rows in a row count as "this device's key does not
/// match the room's" rather than "one odd row".
///
/// One row can be unreadable on its own (a device that sealed it under a key
/// it should not have had — a device that joined the group late and derived
/// the wrong key). A run of them means the whole room is unreadable, and the
/// room is not worth keeping open: say so, loudly, and stop pretending the
/// session is healthy.
const UNREADABLE_RUN_LIMIT: u64 = 3;

/// After the run limit trips once, how many more unreadable rows between the
/// (rare) summary lines. A room whose key this device doesn't hold has every
/// row unreadable: a line per row turned a 2,700-row room into 2,700 ERRORs
/// within one backfill (2026-12-06: 137k such lines).
const UNREADABLE_SUMMARY_EVERY: u64 = 1024;

/// Per-client tuning.
#[derive(Clone, Copy, Debug)]
pub struct ChatTuning {
    pub probe_quiet: Duration,
}

impl Default for ChatTuning {
    fn default() -> Self {
        Self {
            probe_quiet: PROBE_QUIET_DEFAULT,
        }
    }
}

/// Connection/sync lifecycle notifications (best-effort broadcast).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatEvent {
    /// Joined (or re-joined); the hello state has been received.
    Connected,
    /// Backfill finished — the doc is converged with the room at this head.
    CaughtUp { head_seq: u64 },
    /// Remote rows/acks were applied through the sink — republish.
    Applied,
    /// The connection dropped; the client is backing off before redialing.
    Disconnected,
    /// A remote device's presence beat arrived.
    Presence,
    /// The server's headSeq is behind our persisted cursor — the room was
    /// reset/wiped. The catch-up treats the cursor as fresh; the HOST should
    /// react by re-seeding via checkpoint (chat-room.ts `/reset` recovery).
    ServerReset,
    /// A queued batch was permanently rejected (or refused at enqueue) and
    /// dropped from the replay queue. The ops remain in the local doc; the
    /// row-path for them is gone, so they reach peers only when THIS device
    /// next posts a checkpoint — the C3 host should treat this event as a
    /// checkpoint trigger, not a shrug.
    PushRejected,
}

// ── engine-facing traits ────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowImportOutcome {
    Applied,
    /// The update is buffered in memory until missing causal history arrives.
    /// It is not represented in an exported snapshot yet.
    PendingDependencies,
}

/// Where remote bytes land. Imports may be coalesced in memory, but durable
/// snapshots must commit content AND an applied cursor in one transaction.
/// Capture the cursor before exporting, so disk may lag without skipping rows.
pub trait ChatDocSink: Send + Sync + 'static {
    /// Only causal-aware snapshot/cursor transactions may skip legacy repair.
    fn cursor_is_verified(&self) -> bool {
        false
    }
    /// Catch-up may lower the room cursor after a reset or legacy repair.
    fn reset_cursor(&self, _cursor: u64) {}

    /// Durable publication hooks. In-memory/test sinks may use the defaults.
    fn pending_updates(&self) -> Result<Vec<(String, Vec<u8>)>, String> {
        Ok(Vec::new())
    }
    fn persist_update(&self, _batch_id: &str, _bytes: &[u8]) -> Result<(), String> {
        Ok(())
    }
    fn acknowledge_update(&self, _batch_id: &str) -> Result<(), String> {
        Ok(())
    }
    /// Keep permanently rejected operations durable until checkpointed.
    fn reject_update(&self, _batch_id: &str) -> Result<(), String> {
        Ok(())
    }

    /// Import one remote update row with a proposed contiguous cursor. A
    /// pending import must not persist that cursor; the client repairs it.
    fn apply_row(&self, bytes: &[u8], cursor: u64) -> RowImportOutcome;
    /// Historical rows from a backfill/HTTP pull. The default keeps existing
    /// sinks compatible; presentation-aware sinks record a replay cutoff.
    fn apply_replay_row(&self, bytes: &[u8], cursor: u64) -> RowImportOutcome {
        self.apply_row(bytes, cursor)
    }
    /// Replace/merge from a checkpoint blob; `cursor` is its checkpointSeq.
    fn apply_checkpoint(&self, bytes: &[u8], cursor: u64) -> Result<(), String>;
    /// Client-side precision (replaces the server VV diff): is the server
    /// checkpoint's frontier already contained in the local doc?
    fn contains_frontier(&self, frontier: &[u8]) -> bool;
    /// An own-write ack advanced the cursor with no content change.
    fn advance_cursor(&self, cursor: u64);

    // The relay layer (docs/design/relay-layer.md). Sinks without it answer as
    // a doc nobody can sync with.

    /// This doc's encoded version vector; `None` = relay sync unavailable.
    fn relay_version(&self) -> Option<Vec<u8>> {
        None
    }
    /// The encoded version holds ops this doc doesn't have.
    fn relay_lacks(&self, _version: &[u8]) -> bool {
        false
    }
    /// This doc holds ops the encoded version doesn't.
    fn relay_behind(&self, _version: &[u8]) -> bool {
        false
    }
    /// One causally complete blob of everything since the encoded version.
    fn relay_export(&self, _since: &[u8]) -> Option<Vec<u8>> {
        None
    }
    /// Import a relayed update. `history`: it's catch-up, not live. A parked
    /// import doesn't advance anything; version exchange fills the gap.
    fn relay_import(&self, _bytes: &[u8], _history: bool) -> crate::chat_relay::RelayImport {
        crate::chat_relay::RelayImport::Applied
    }
    /// Everything imported so far is saved on this device.
    fn relay_durable(&self) -> bool {
        true
    }
    /// The room holds a checkpoint this doc lacks. May it wait? On a relaying chat
    /// a checkpoint moves with every turn and is a whole chat's bytes, while a host
    /// that's around sends only what's missing. A phone says yes while it has
    /// something to show, and asks for the checkpoint with
    /// [`ChatClient::read_deferred_checkpoint`] if the host doesn't come through.
    fn relay_defer_checkpoint(&self) -> bool {
        false
    }
}

/// `GET /chat2/{chatId}/checkpoint` over HTTP. Implementations should resume
/// partial downloads with `Range: bytes=N-` (the DO serves 206) — that
/// resumability is the point of checkpoint-over-HTTP vs export-per-join.
pub trait CheckpointFetcher: Send + Sync + 'static {
    fn fetch(&self) -> BoxFuture<'static, Result<Vec<u8>, SyncError>>;
}

/// Plain-HTTPS pull/push seam — the airplane-wifi transport. `fetch_rows`
/// GETs `/chat2/{id}/rows?after=` and returns the body: u32-LE
/// length-prefixed frames (state, rows, rowsDone — the WS encoding). `push`
/// POSTs one batch to `/chat2/{id}/rows?batchId=` and returns the JSON ack.
/// Both are safe at-least-once: batchId dedupe and Loro re-import no-ops.
pub trait ChatTransport: Send + Sync + 'static {
    fn fetch_rows(&self, after: u64) -> BoxFuture<'static, Result<Vec<u8>, SyncError>>;
    /// A pull because sockets aren't working here. With the relay layer on, this
    /// reader can't get relay frames, so it tells the room it needs stored rows.
    fn fetch_rows_fallback(&self, after: u64) -> BoxFuture<'static, Result<Vec<u8>, SyncError>> {
        self.fetch_rows(after)
    }
    fn push(
        &self,
        batch_id: String,
        bytes: Vec<u8>,
    ) -> BoxFuture<'static, Result<String, SyncError>>;
    /// The room's `/tail` sidecar, if it has one. The body is a sealed
    /// envelope (`crate::cipher`): the relay stores transcript text, so the
    /// bytes must be opened with the group key before they are parsed.
    /// Best-effort: missing/unsupported is `Ok(None)`, never a sync failure.
    fn fetch_tail(&self) -> BoxFuture<'static, Result<Option<Vec<u8>>, SyncError>> {
        Box::pin(async { Ok(None) })
    }
}

// ── catch-up planning (pure — the client-side precision rule) ───────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CatchUpPlan {
    /// Local doc already contains the checkpoint frontier (or there is no
    /// checkpoint): stream rows only.
    RowsOnly { after: u64 },
    /// Fetch + import the checkpoint first, then rows after it.
    CheckpointThenRows { after: u64 },
}

/// Decide the catch-up path from the hello state. `frontier_contained` is the
/// sink's verdict on the checkpoint frontier payload.
pub fn plan_catch_up(
    cursor: u64,
    state: &wire::StateHeader,
    frontier_contained: bool,
) -> CatchUpPlan {
    // A cursor ahead of the server means the server lost state (reset/wipe);
    // our cursor is meaningless there — treat as fresh.
    let cursor = if cursor > state.head_seq { 0 } else { cursor };
    // Presence test is the SIZE, not the seq: a freshly SEEDED room's
    // checkpoint legitimately covers seq 0 (M1 seeds before any rows
    // exist), and seq==0 misread as "no checkpoint" made every adopted
    // reader skip the seed and render an empty transcript (caught by the
    // 2026-08-10 cutover gauntlet).
    if state.checkpoint_size == 0 {
        return CatchUpPlan::RowsOnly { after: cursor };
    }
    if frontier_contained {
        // Rows ≤ checkpointSeq are covered by a checkpoint we already
        // contain — skip straight past them even if our cursor is older.
        CatchUpPlan::RowsOnly {
            after: cursor.max(state.checkpoint_seq),
        }
    } else {
        CatchUpPlan::CheckpointThenRows {
            after: state.checkpoint_seq,
        }
    }
}

// ── transport plumbing (binary sibling of registry.rs's TextPipe) ───────────

pub(crate) struct BinPipe {
    pub(crate) tx: mpsc::Sender<Vec<u8>>,
    pub(crate) rx: mpsc::Receiver<Vec<u8>>,
}

pub(crate) trait BinConnector: Send + Sync + 'static {
    fn connect(&self) -> BoxFuture<'static, Result<BinPipe, SyncError>>;
}

struct WsBinConnector {
    url: Arc<dyn UrlProvider>,
}

impl BinConnector for WsBinConnector {
    fn connect(&self) -> BoxFuture<'static, Result<BinPipe, SyncError>> {
        let provider = self.url.clone();
        Box::pin(async move {
            let budget = crate::budget::shared().stats();
            tracing::debug!(sockets = budget.sockets, socket_limit = budget.socket_limit, socket_waiting = budget.socket_waiting, "chat2 dial: waiting for a socket slot");
            let socket_permit = crate::budget::shared().socket().await?;
            let dial_permit = crate::budget::shared().dial().await?;
            tracing::debug!("chat2 dial: slots held; getting the token");
            let url = provider.url().await?;
            tracing::debug!("chat2 dial: connecting");
            let ws = crate::dial::connect_ws(&url).await.map_err(|e| {
                crate::budget::shared().observe_error(&e);
                SyncError::WebSocket(e.to_string())
            })?;
            drop(dial_permit);
            tracing::debug!("chat2 dial: connected");
            let (out_tx, out_rx) = mpsc::channel(64);
            let (in_tx, in_rx) = mpsc::channel(64);
            tokio::spawn(async move {
                let _socket_permit = socket_permit;
                crate::socket::pump(ws, out_rx, in_tx, WsMessage::Binary, |frame| match frame {
                    WsMessage::Binary(bytes) => Some(bytes),
                    _ => None,
                })
                .await;
                tracing::debug!("chat2 socket closed; its slot is free");
            });
            Ok(BinPipe {
                tx: out_tx,
                rx: in_rx,
            })
        })
    }
}

// ── shared client state ─────────────────────────────────────────────────────

#[derive(Clone)]
struct PendingPush {
    batch_id: String,
    bytes: Vec<u8>,
    durable: bool,
}

#[derive(Default)]
struct Shared {
    cursor: u64,
    caught_up: bool,
    /// Wake receipts need a read started after the receipt, not an old
    /// caught-up flag. Tickets survive reconnects within this client.
    refresh_requested: u64,
    refresh_completed: u64,
    pending: VecDeque<PendingPush>,
    /// Last hello/probe view of the server log (checkpoint-policy inputs).
    server: Option<wire::StateHeader>,
    /// Set by a transient (`quota`) rejection: re-push at this instant
    /// instead of waiting for the next enqueue/probe/reconnect.
    retry_at: Option<tokio::time::Instant>,
    /// True while draining a quota-rejected queue. Retry ticks then probe
    /// with the HEAD batch only (a full-queue replay would itself consume
    /// the server's quota window — N pending × 12 ticks/window livelocks
    /// past N≈25), and each ack immediately re-arms the clock until the
    /// queue empties.
    quota_blocked: bool,
    /// Consecutive `quota` rejections since the last accepted push: each one
    /// doubles the retry clock (`QUOTA_RETRY` → `QUOTA_WINDOW`). The session
    /// loop asked for the head alone, but a fixed 5 s clock still re-spent
    /// the 8 MiB window on one 1 MiB batch forever (the 2026-12-07 storm).
    quota_strikes: u8,
    /// A row/ack arrived with `seq > cursor + 1`: rows exist that this
    /// client never received (live broadcast outran the backfill — the
    /// mid-join race). The cursor must NOT skip the hole (skipped rows'
    /// dependents park invisibly in loro's pending buffer and the doc
    /// reads empty forever — the 2026-08-19 empty-doc/advanced-cursor
    /// wedge); instead this flag asks the session loop for a rowsReq
    /// backfill from the honest cursor.
    gap_repair: bool,
    /// Serialization is independent of whether imported rows are historical.
    rows_req_outstanding: bool,
    /// The last page ended at the room's body cap; rows remain after the
    /// cursor and the continuation is a plain next page, NOT a gap.
    rows_truncated: bool,
    /// Cursor the truncated page was requested from — a page that returns
    /// truncated without moving it must redial instead of looping.
    rows_truncated_at: u64,
    replaying_gap: bool,
    /// A complete HTTP pull may repair an old socket gap, never a newer one.
    row_gap_generation: u64,
    /// HTTP polling also has a live mode. Reopening/probing a chat or losing
    /// delivery starts a new replay epoch; a complete pull establishes its
    /// baseline. Failed socket dials alone do not disable live HTTP animation.
    http_replay_epoch: u64,
    http_live_epoch: Option<u64>,
    /// Contiguous room rows can still lack CRDT dependencies. Re-fetch the
    /// checkpoint even if its advertised frontier appears locally contained.
    needs_checkpoint: bool,
    /// Prevent an overlapping HTTP/socket catch-up from clearing a newer gap.
    causal_gap_generation: u64,
    /// This session's room has the relay layer, so a row can depend on ops that
    /// were only ever relayed. No checkpoint or row can fill that gap; a peer can.
    relay_session: bool,
    /// A row parked that way. The cursor holds below it, later rows still import,
    /// and nobody redials: the row is read again once a peer has filled the gap.
    relay_parked: bool,
    /// A parked row first gets the ordinary repair, one checkpoint read: it may be
    /// an old cursor's gap, which a checkpoint does fill. Reading the same checkpoint
    /// again can't do better, with or without the layer.
    parked_checkpoint_tried: bool,
    /// The checkpoint that read was of, to notice a newer one.
    room_frontier: Vec<u8>,
    /// How long a parked row next waits before it's read again. It outlives the
    /// session, so rejoining to hear about a newer checkpoint keeps backing off.
    park_wait: Option<Duration>,
    /// The room's checkpoint isn't in this doc, and the sink chose to wait.
    checkpoint_deferred: bool,
    /// Rows this device could not open: sealed under a key it does not hold.
    /// Counted, not fatal — see [`Actor::skip_unreadable_row`].
    unreadable_rows: u64,
    /// Unreadable rows in a row (no readable one since). A run of them means
    /// this device's key and the room's key disagree.
    unreadable_run: u64,
}

// Retry failed writes before network admission. Do not reinsert already-ACKed
// batches when the HTTP and socket paths race using cloned pending lists.
fn ensure_durable(shared: &Mutex<Shared>, sink: &dyn ChatDocSink, push: &PendingPush) -> bool {
    if push.durable {
        return true;
    }
    let mut shared = lock(shared);
    let Some(pending) = shared
        .pending
        .iter_mut()
        .find(|p| p.batch_id == push.batch_id)
    else {
        return true;
    };
    if pending.durable {
        return true;
    }
    match sink.persist_update(&pending.batch_id, &pending.bytes) {
        Ok(()) => {
            pending.durable = true;
            true
        }
        Err(err) => {
            tracing::error!(%err, "chat2: outbox retry failed");
            false
        }
    }
}

// Old clients could persist cursors beyond missing causal history. Repair
// legacy snapshots once, on either transport; verified atomic snapshots keep
// their cursor even if the host has been unable to upload a large checkpoint.
fn apply_cursor_amnesty(
    shared: &Mutex<Shared>,
    sink: &dyn ChatDocSink,
    state: &wire::StateHeader,
    done: &std::sync::atomic::AtomicBool,
) {
    use std::sync::atomic::Ordering::Relaxed;
    if done.swap(true, Relaxed) || sink.cursor_is_verified() {
        return;
    }
    let clamp_to = if state.checkpoint_size > 0 {
        state.checkpoint_seq
    } else {
        0
    };
    let mut shared = lock(shared);
    if shared.cursor > clamp_to {
        tracing::info!(
            from = shared.cursor,
            to = clamp_to,
            "chat2: one-time legacy cursor repair"
        );
        sink.reset_cursor(0);
        shared.cursor = clamp_to;
    }
}

fn apply_remote_row(
    shared: &Mutex<Shared>,
    sink: &dyn ChatDocSink,
    bytes: &[u8],
    seq: u64,
    replay: bool,
) {
    let cursor = {
        let mut shared = lock(shared);
        if seq > shared.cursor.saturating_add(1) {
            if !shared.relay_parked {
                shared.gap_repair = true;
                shared.row_gap_generation = shared.row_gap_generation.wrapping_add(1);
            }
            shared.cursor
        } else {
            shared.cursor.max(seq)
        }
    };
    // Import may fire document subscriptions, so never hold the client lock
    // across the sink call.
    let outcome = if replay {
        sink.apply_replay_row(bytes, cursor)
    } else {
        sink.apply_row(bytes, cursor)
    };
    let mut shared = lock(shared);
    match outcome {
        RowImportOutcome::Applied => {
            shared.cursor = shared.cursor.max(cursor);
            // A readable row ends any run of unreadable ones.
            shared.unreadable_run = 0;
            if !shared.relay_parked {
                shared.park_wait = None;
            }
        }
        RowImportOutcome::PendingDependencies
            if shared.parked_checkpoint_tried
                || (shared.relay_session
                    && shared.server.is_none_or(|server| server.checkpoint_size == 0)) =>
        {
            shared.relay_parked = true;
            tracing::info!(seq, cursor = shared.cursor, "chat2: row waits on history no checkpoint holds");
        }
        RowImportOutcome::PendingDependencies => {
            shared.parked_checkpoint_tried = true;
            shared.needs_checkpoint = true;
            shared.causal_gap_generation = shared.causal_gap_generation.wrapping_add(1);
            tracing::warn!(
                seq,
                cursor = shared.cursor,
                "chat2: missing causal history; holding cursor and refreshing checkpoint"
            );
        }
    }
}

/// `nia sync` surface (plan: cursor / headSeq / floorLag / pendingPushes).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ChatStatsSnapshot {
    pub connected: bool,
    /// A state answer (socket hello or HTTPS pull) has been received —
    /// until then every server-side field below is a placeholder zero, and
    /// consumers like the host's bootstrap heal must not act on them.
    pub server_known: bool,
    pub cursor: u64,
    pub head_seq: u64,
    pub seq_floor: u64,
    pub checkpoint_seq: u64,
    /// Byte size of the room's stored checkpoint (0 = none). The host's
    /// bootstrap heal keys off this: a room with rows but NO checkpoint
    /// cannot cover its rows' causal deps for cold readers.
    pub checkpoint_size: u64,
    pub row_count: u64,
    pub row_bytes: u64,
    pub pending_pushes: u64,
    pub rejoins: u64,
    pub disconnects: u64,
    pub rejected: u64,
    /// Times a hello found the server behind our cursor (room reset/wiped).
    /// Nonzero means the host owes the room a re-seed checkpoint.
    pub server_resets: u64,
    /// Rows this device could not open: sealed under a key it does not hold.
    /// They are skipped (the room keeps running), but a rising count says
    /// this device's key does not match the group's.
    pub unreadable_rows: u64,
}

fn retry_jitter(max: Duration) -> Duration {
    let random = u64::from_le_bytes(uuid::Uuid::new_v4().as_bytes()[..8].try_into().unwrap());
    Duration::from_millis(random % (max.as_millis() as u64 + 1))
}

/// A row this device cannot open: counted, and the cursor walks past it.
///
/// The row is sealed under a key this device does not hold (a device that
/// joined the group late and derived the wrong key). It will never open, so
/// it is skipped rather than fatal — but the contiguity rule still holds:
/// the cursor claims "every row ≤ cursor is in the doc", and this row is
/// not in the doc, so the claim is narrowed to "in the doc or known
/// unreadable" by walking past it.
fn note_unreadable_row(shared: &Mutex<Shared>, seq: u64) {
    let (run, total) = {
        let mut shared = lock(shared);
        shared.unreadable_rows = shared.unreadable_rows.wrapping_add(1);
        shared.unreadable_run = shared.unreadable_run.wrapping_add(1);
        // Walk the cursor over the row ONLY when it is the next one: the
        // cursor claims "every row ≤ cursor is in the doc", and a row that
        // was never received must stay behind it (a backfill fetches it).
        // The unreadable row is the one exception the claim makes room for.
        if seq == shared.cursor.saturating_add(1) {
            shared.cursor = seq;
        }
        (shared.unreadable_run, shared.unreadable_rows)
    };
    if run == 1 {
        tracing::warn!(seq, total, "chat2: a row arrived that this device cannot open; skipped");
    } else if run == UNREADABLE_RUN_LIMIT {
        tracing::error!(
            seq,
            total,
            run,
            "chat2: this device cannot open the room's rows; its key does not match the group's"
        );
    } else if run > UNREADABLE_RUN_LIMIT && total % UNREADABLE_SUMMARY_EVERY == 0 {
        // Still unreadable, one row at a time: a periodic line says the
        // condition persists without one ERROR per row (see the const's note).
        tracing::error!(seq, total, run, "chat2: still cannot open this room's rows");
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

// ── the client ──────────────────────────────────────────────────────────────

/// A live chat2-room membership for one chat doc.
pub struct ChatClient {
    sink: Arc<dyn ChatDocSink>,
    shared: Arc<Mutex<Shared>>,
    events: broadcast::Sender<ChatEvent>,
    shutdown: watch::Sender<bool>,
    nudge: mpsc::Sender<()>,
    probe: mpsc::Sender<()>,
    redial: mpsc::Sender<()>,
    presence_out: mpsc::Sender<(i64, Vec<u8>)>,
    flags: Arc<Flags>,
    task: Option<tokio::task::JoinHandle<()>>,
    offline_task: Arc<Mutex<Option<tokio::task::JoinHandle<()>>>>,
    relay: Option<crate::chat_relay::RelayHandle>,
    /// Tail sidecar fetched during a large-checkpoint catch-up, for a
    /// first-screen preview. It is NOT imported into the doc (the real rows
    /// carry the same messages); consumers may render it while they wait.
    tail: Arc<Mutex<Option<Arc<Vec<u8>>>>>,
}

#[derive(Default)]
struct Flags {    connected: std::sync::atomic::AtomicBool,
    rejoins: std::sync::atomic::AtomicU64,
    disconnects: std::sync::atomic::AtomicU64,
    rejected: std::sync::atomic::AtomicU64,
    server_resets: std::sync::atomic::AtomicU64,
    /// Monotonic dial-attempt counter; each attempt's number is its trace id
    /// in logs, so an incident reads as one numbered sequence.
    dial_seq: std::sync::atomic::AtomicU64,
    /// Dials failed since the last hello answer.
    failed_dials: std::sync::atomic::AtomicU64,
    /// When the first of those failed dials was noticed.
    failing_since: Mutex<Option<tokio::time::Instant>>,
    /// This session's room's answer about the relay layer (`ROOM_*`).
    room_answer: std::sync::atomic::AtomicU8,
    /// Dials keep failing while HTTPS works: this network has no sockets.
    socketless: std::sync::atomic::AtomicBool,
    /// The room says ops were relayed that no checkpoint holds.
    room_relay_dirty: std::sync::atomic::AtomicBool,
}

/// Dials that must fail, with HTTPS working, before this counts as a network
/// without sockets. A brief drop isn't one, and nor is a laptop asleep: there
/// HTTPS fails too.
const FALLBACK_AFTER_FAILED_DIALS: u64 = 3;
/// And for this long. Three dials can fail in two seconds, and a network coming back
/// answers HTTPS first. Calling that socketless tells the room to treat this device as an
/// old reader, which moves the chat off relaying for every device for ten minutes.
const FALLBACK_AFTER_FAILING_FOR: Duration = Duration::from_secs(30);
/// How long a send for the queue waits for a socket before going over HTTPS.
const QUEUE_HOLD_WHILE_DIALING: Duration = Duration::from_secs(5);

const ROOM_NO_ANSWER: u8 = 0;
const ROOM_NO_LAYER: u8 = 1;
const ROOM_HAS_LAYER: u8 = 2;

/// A row parked on history only peers hold: how soon to ask again, and the most
/// it waits. Backs off so a chat whose host stays away lets its room hibernate.
const RELAY_PARK_RECHECK: Duration = Duration::from_secs(5);
const RELAY_PARK_RECHECK_MAX: Duration = Duration::from_secs(300);
/// From this wait on, a parked row's recheck joins the room again, to hear whether
/// its checkpoint has changed.
const PARKED_REHELLO: Duration = Duration::from_secs(20);

/// The chat id a chat2 room URL names (`…/chat2/{id}/ws`), or `""` when the
/// URL names none (a connector that doesn't speak the room URL shape).
fn room_from_url(url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let mut parts = path.split('/');
    while let Some(part) = parts.next() {
        if part == "chat2" {
            return parts.next().unwrap_or("").to_owned();
        }
    }
    String::new()
}

impl ChatClient {
    /// Connect (fixed URL — dev/tests). The chat's id is read from the URL
    /// (`…/chat2/{id}/ws`), so its payloads are bound to it.
    pub async fn connect(
        url: &str,
        sink: Arc<dyn ChatDocSink>,
        fetcher: Arc<dyn CheckpointFetcher>,
        device_id: &str,
        initial_cursor: u64,
    ) -> Result<Self, SyncError> {
        let connector = Arc::new(WsBinConnector {
            url: Arc::new(StaticUrl(url.to_string())),
        });
        Self::connect_with_tuned_room(
            connector,
            sink,
            fetcher,
            device_id,
            initial_cursor,
            ChatTuning::default(),
            room_from_url(url),
        )
        .await
    }

    /// Connect with a per-dial URL provider (fresh `?token=` every attempt).
    /// Resolves once hello/state lands AND the initial catch-up (checkpoint
    /// if needed + row backfill) completes; first-attempt failures are `Err`
    /// (callers own the initial-join retry). After that it reconnects itself.
    pub async fn connect_via(
        provider: Arc<dyn UrlProvider>,
        sink: Arc<dyn ChatDocSink>,
        fetcher: Arc<dyn CheckpointFetcher>,
        device_id: &str,
        initial_cursor: u64,
    ) -> Result<Self, SyncError> {
        let connector = Arc::new(WsBinConnector { url: provider });
        Self::connect_with_tuned(
            connector,
            sink,
            fetcher,
            device_id,
            initial_cursor,
            ChatTuning::default(),
        )
        .await
    }

    /// Connect with a plain-HTTPS pull/push seam alongside the socket: the
    /// construction resolves immediately (local-first — the doc is usable
    /// now and converging it is the actor's ongoing job), an HTTP pull
    /// bootstraps in ~1 RTT while the WS spends its round trips, and every
    /// backoff cycle syncs over HTTPS so a network that never passes the
    /// upgrade still converges and still delivers sends.
    pub async fn connect_via_transport(
        provider: Arc<dyn UrlProvider>,
        sink: Arc<dyn ChatDocSink>,
        fetcher: Arc<dyn CheckpointFetcher>,
        device_id: &str,
        initial_cursor: u64,
        transport: Arc<dyn ChatTransport>,
    ) -> Result<Self, SyncError> {
        Self::connect_via_relay(
            provider,
            sink,
            fetcher,
            device_id,
            initial_cursor,
            transport,
            None,
            None,
            "",
        )
        .await
    }

    /// [`Self::connect_via_transport`], asking the room for the relay layer when
    /// `relay` is given. Without it, every byte on the wire is as before.
    ///
    /// `group_key` seals every payload that leaves this device and opens the
    /// ones that arrive; `None` (an unpaired device, dev mode) keeps the
    /// pre-pairing behaviour of plain payloads. `room` is the chat's id: sealed
    /// rows and checkpoints are bound to it.
    #[allow(clippy::too_many_arguments)]
    pub async fn connect_via_relay(
        provider: Arc<dyn UrlProvider>,
        sink: Arc<dyn ChatDocSink>,
        fetcher: Arc<dyn CheckpointFetcher>,
        device_id: &str,
        initial_cursor: u64,
        transport: Arc<dyn ChatTransport>,
        relay: Option<crate::chat_relay::RelayHandle>,
        group_key: Option<Arc<dyn GroupKeySource>>,
        room: &str,
    ) -> Result<Self, SyncError> {
        let connector = Arc::new(WsBinConnector { url: provider });
        Self::connect_full_room(
            connector,
            sink,
            fetcher,
            device_id,
            initial_cursor,
            ChatTuning::default(),
            Some(transport),
            relay,
            group_key,
            room.to_owned(),
        )
        .await
    }

    pub(crate) async fn connect_with_tuned(
        connector: Arc<dyn BinConnector>,
        sink: Arc<dyn ChatDocSink>,
        fetcher: Arc<dyn CheckpointFetcher>,
        device_id: &str,
        initial_cursor: u64,
        tuning: ChatTuning,
    ) -> Result<Self, SyncError> {
        Self::connect_with_tuned_room(
            connector,
            sink,
            fetcher,
            device_id,
            initial_cursor,
            tuning,
            String::new(),
        )
        .await
    }

    /// [`Self::connect_with_tuned`], with the chat its payloads are bound to.
    pub(crate) async fn connect_with_tuned_room(
        connector: Arc<dyn BinConnector>,
        sink: Arc<dyn ChatDocSink>,
        fetcher: Arc<dyn CheckpointFetcher>,
        device_id: &str,
        initial_cursor: u64,
        tuning: ChatTuning,
        room: String,
    ) -> Result<Self, SyncError> {
        Self::connect_with_transport_room(
            connector,
            sink,
            fetcher,
            device_id,
            initial_cursor,
            tuning,
            None,
            room,
        )
        .await
    }

    pub(crate) async fn connect_with_transport(
        connector: Arc<dyn BinConnector>,
        sink: Arc<dyn ChatDocSink>,
        fetcher: Arc<dyn CheckpointFetcher>,
        device_id: &str,
        initial_cursor: u64,
        tuning: ChatTuning,
        transport: Option<Arc<dyn ChatTransport>>,
    ) -> Result<Self, SyncError> {
        Self::connect_with_transport_room(
            connector,
            sink,
            fetcher,
            device_id,
            initial_cursor,
            tuning,
            transport,
            String::new(),
        )
        .await
    }

    async fn connect_with_transport_room(
        connector: Arc<dyn BinConnector>,
        sink: Arc<dyn ChatDocSink>,
        fetcher: Arc<dyn CheckpointFetcher>,
        device_id: &str,
        initial_cursor: u64,
        tuning: ChatTuning,
        transport: Option<Arc<dyn ChatTransport>>,
        room: String,
    ) -> Result<Self, SyncError> {
        Self::connect_with_transport_and_key_room(
            connector,
            sink,
            fetcher,
            device_id,
            initial_cursor,
            tuning,
            transport,
            None,
            room,
        )
        .await
    }

    /// [`Self::connect_with_transport`], with the group's key: every payload
    /// this client sends is sealed with it, and every payload it receives is
    /// opened with it.
    pub(crate) async fn connect_with_transport_and_key(
        connector: Arc<dyn BinConnector>,
        sink: Arc<dyn ChatDocSink>,
        fetcher: Arc<dyn CheckpointFetcher>,
        device_id: &str,
        initial_cursor: u64,
        tuning: ChatTuning,
        transport: Option<Arc<dyn ChatTransport>>,
        group_key: Option<Arc<dyn GroupKeySource>>,
    ) -> Result<Self, SyncError> {
        Self::connect_with_transport_and_key_room(
            connector,
            sink,
            fetcher,
            device_id,
            initial_cursor,
            tuning,
            transport,
            group_key,
            String::new(),
        )
        .await
    }

    async fn connect_with_transport_and_key_room(
        connector: Arc<dyn BinConnector>,
        sink: Arc<dyn ChatDocSink>,
        fetcher: Arc<dyn CheckpointFetcher>,
        device_id: &str,
        initial_cursor: u64,
        tuning: ChatTuning,
        transport: Option<Arc<dyn ChatTransport>>,
        group_key: Option<Arc<dyn GroupKeySource>>,
        room: String,
    ) -> Result<Self, SyncError> {
        Self::connect_full_room(
            connector,
            sink,
            fetcher,
            device_id,
            initial_cursor,
            tuning,
            transport,
            None,
            group_key,
            room,
        )
        .await
    }

    /// [`Self::connect_full_room`], for a client whose payloads carry no
    /// context (in-crate tests; every production caller names its chat).
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn connect_full(
        connector: Arc<dyn BinConnector>,
        sink: Arc<dyn ChatDocSink>,
        fetcher: Arc<dyn CheckpointFetcher>,
        device_id: &str,
        initial_cursor: u64,
        tuning: ChatTuning,
        transport: Option<Arc<dyn ChatTransport>>,
        relay: Option<crate::chat_relay::RelayHandle>,
        group_key: Option<Arc<dyn GroupKeySource>>,
    ) -> Result<Self, SyncError> {
        Self::connect_full_room(
            connector,
            sink,
            fetcher,
            device_id,
            initial_cursor,
            tuning,
            transport,
            relay,
            group_key,
            String::new(),
        )
        .await
    }

    /// [`Self::connect_full`], with the chat its payloads are bound to.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn connect_full_room(
        connector: Arc<dyn BinConnector>,
        sink: Arc<dyn ChatDocSink>,
        fetcher: Arc<dyn CheckpointFetcher>,
        device_id: &str,
        initial_cursor: u64,
        tuning: ChatTuning,
        transport: Option<Arc<dyn ChatTransport>>,
        relay: Option<crate::chat_relay::RelayHandle>,
        group_key: Option<Arc<dyn GroupKeySource>>,
        room: String,
    ) -> Result<Self, SyncError> {
        let (events, _) = broadcast::channel(256);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let (ready_tx, ready_rx) = oneshot::channel();
        let (nudge_tx, nudge_rx) = mpsc::channel(1);
        let (probe_tx, probe_rx) = mpsc::channel(1);
        let (redial_tx, redial_rx) = mpsc::channel(1);
        let (presence_tx, presence_rx) = mpsc::channel(4);
        let shared = Arc::new(Mutex::new(Shared {
            cursor: initial_cursor,
            pending: sink
                .pending_updates()
                .map_err(SyncError::Protocol)?
                .into_iter()
                .map(|(batch_id, bytes)| PendingPush {
                    batch_id,
                    bytes,
                    durable: true,
                })
                .collect(),
            ..Shared::default()
        }));
        let flags = Arc::new(Flags::default());
        let offline_task = Arc::new(Mutex::new(None));
        let tail: Arc<Mutex<Option<Arc<Vec<u8>>>>> = Arc::new(Mutex::new(None));

        let actor = Actor {
            shared: shared.clone(),
            sink: sink.clone(),
            fetcher,
            device_id: device_id.to_string(),
            connector,
            tuning,
            events: events.clone(),
            shutdown: shutdown_rx,
            nudge_rx,
            probe_rx,
            redial_rx,
            presence_rx,
            flags: flags.clone(),
            resumed: false,
            cursor_amnesty_done: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            transport,
            offline_task: offline_task.clone(),
            sync_busy: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            checkpoint_gate: Arc::new(tokio::sync::Mutex::new(())),
            relay: relay.clone(),
            group_key,
            room,
            tail: tail.clone(),
        };
        let task = tokio::spawn(actor.run(ready_tx));

        // Own both actor tasks BEFORE the await. Cancelling a timed-out
        // construction must not detach its JoinHandle and leak a live socket.
        let client = Self {
            sink,
            shared,
            events,
            shutdown: shutdown_tx,
            nudge: nudge_tx,
            probe: probe_tx,
            redial: redial_tx,
            presence_out: presence_tx,
            flags,
            task: Some(task),
            offline_task,
            relay,
            tail,
        };
        match ready_rx.await {
            Ok(Ok(())) => Ok(client),
            Ok(Err(err)) => Err(err),
            Err(_) => Err(SyncError::Closed),
        }
    }

    pub fn events(&self) -> broadcast::Receiver<ChatEvent> {
        self.events.subscribe()
    }

    /// This session's room offered the relay layer.
    pub fn relay_room(&self) -> bool {
        self.relay_answer() == Some(true)
    }

    /// The room's answer about the layer. `None`: no session has one right now.
    pub fn relay_answer(&self) -> Option<bool> {
        match self.flags.room_answer.load(std::sync::atomic::Ordering::Acquire) {
            ROOM_HAS_LAYER => Some(true),
            ROOM_NO_LAYER => Some(false),
            _ => None,
        }
    }

    /// The room remembers relaying that no checkpoint has healed, whatever this
    /// device's chat row says about the generation.
    pub fn room_relay_dirty(&self) -> bool {
        self.flags.room_relay_dirty.load(std::sync::atomic::Ordering::Acquire)
    }

    /// The room's checkpoint is known not to be in this doc, and hasn't been read.
    pub fn checkpoint_deferred(&self) -> bool {
        lock(&self.shared).checkpoint_deferred
    }

    /// Stop waiting: read the checkpoint now, unless peers have since filled the doc
    /// past it. A fresh session makes the read, as any causal repair does.
    pub fn read_deferred_checkpoint(&self) {
        let mut shared = lock(&self.shared);
        if !std::mem::take(&mut shared.checkpoint_deferred)
            || self.sink.contains_frontier(&shared.room_frontier)
        {
            return;
        }
        shared.needs_checkpoint = true;
        shared.causal_gap_generation = shared.causal_gap_generation.wrapping_add(1);
        drop(shared);
        self.redial();
    }

    /// Sockets don't work on this network, though HTTPS does.
    pub fn socketless(&self) -> bool {
        self.flags.socketless.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Nothing can be waiting unread in the room's queue. The HTTPS pull can finish
    /// a catch-up before any socket does, and it doesn't read the queue, so a socket
    /// must have answered too. Without one, a socketless pull drained the queue into
    /// the rows it read.
    fn queue_read_settled(&self) -> bool {
        let Some(relay) = &self.relay else {
            return true;
        };
        match self.relay_answer() {
            Some(true) => relay.queue_settled(),
            Some(false) => true,
            None => self.socketless(),
        }
    }

    /// Send pushes to the room's offline queue, when the room has one. Another
    /// device's ops in a generation 3 chat; a host's go through its doc instead.
    pub fn set_queue_pushes(&self, queue: bool) {
        if let Some(relay) = &self.relay {
            relay.set_queue_pushes(queue);
        }
    }

    /// Queue one local update batch for push (a fresh batch id is minted; the
    /// batch survives reconnects until acked — the server dedupes replays).
    ///
    /// Batches over [`MAX_PUSH_BYTES`] are refused here: the server can never
    /// accept them (`MAX_ROW_BYTES`), and a queued-forever batch would replay
    /// on every reconnect — the exact wedge class chat2 replaces. The ops
    /// stay in the local doc and reach peers via the next checkpoint.
    pub fn enqueue_update(&self, bytes: Vec<u8>) {
        self.enqueue_batch(uuid::Uuid::new_v4().to_string(), bytes);
    }

    /// Queue an already-journaled batch without changing its deduplication ID.
    pub fn enqueue_batch(&self, batch_id: String, bytes: Vec<u8>) {
        let durable = match self.sink.persist_update(&batch_id, &bytes) {
            Ok(()) => true,
            Err(err) => {
                tracing::error!(%err, "chat2: outbox write failed; retaining batch for retry");
                false
            }
        };
        if bytes.len() > MAX_PUSH_BYTES {
            use std::sync::atomic::Ordering::Relaxed;
            tracing::error!(
                bytes = bytes.len(),
                "chat2: update exceeds the row cap; not queued (post-strip \
                 updates are KB-scale — this is an upstream bug)"
            );
            self.flags.rejected.fetch_add(1, Relaxed);
            let _ = self.sink.reject_update(&batch_id);
            let _ = self.events.send(ChatEvent::PushRejected);
            return;
        }
        {
            let mut shared = lock(&self.shared);
            if !shared.pending.iter().any(|p| p.batch_id == batch_id) {
                shared.pending.push_back(PendingPush {
                    batch_id,
                    bytes,
                    durable,
                });
            }
        }
        let _ = self.nudge.try_send(());
    }

    /// Publish this device's presence beat with an opaque payload (cursor
    /// positions etc. — relayed verbatim, never stored).
    pub fn send_presence(&self, at: i64, payload: Vec<u8>) {
        let _ = self.presence_out.try_send((at, payload));
    }

    /// Liveness hint: probe the room now (deadline-checked).
    pub fn probe(&self) {
        let mut shared = lock(&self.shared);
        shared.http_replay_epoch = shared.http_replay_epoch.wrapping_add(1);
        drop(shared);
        let _ = self.probe.try_send(());
    }

    /// Request a fresh, version-fenced catch-up on the existing transport.
    /// Coalesced wakes are covered only by reads started after their ticket.
    pub fn request_catch_up(&self) -> u64 {
        let mut shared = lock(&self.shared);
        shared.refresh_requested += 1;
        let ticket = shared.refresh_requested;
        drop(shared);
        let _ = self.probe.try_send(());
        if let Some(relay) = &self.relay {
            relay.read_queue();
        }
        ticket
    }

    pub fn catch_up_completed(&self, ticket: u64) -> bool {
        let shared = lock(&self.shared);
        shared.refresh_completed >= ticket
            && shared.caught_up
            && !shared.needs_checkpoint
            && !shared.gap_repair
            && self.queue_read_settled()
    }

    /// Escalation: tear the session down and dial a fresh socket.
    pub fn redial(&self) {
        let _ = self.redial.try_send(());
    }

    /// The host posted a checkpoint covering `seq_covered` (C3 policy):
    /// fold it into the cached server view so the thresholds don't re-trip
    /// on stale hello-time numbers every quiesce tick (the DO doesn't
    /// broadcast state after a checkpoint commit).
    pub fn note_checkpoint(&self, seq_covered: u64, size: u64) {
        let mut shared = lock(&self.shared);
        if let Some(server) = &mut shared.server {
            server.checkpoint_seq = seq_covered;
            server.checkpoint_size = size;
            server.seq_floor = seq_covered;
            server.row_count = 0;
            server.row_bytes = 0;
        }
    }

    pub fn delivery_live(&self) -> bool {
        let shared = lock(&self.shared);
        shared.caught_up
            && !shared.needs_checkpoint
            && !shared.gap_repair
            && (self
                .flags
                .connected
                .load(std::sync::atomic::Ordering::Relaxed)
                || shared.http_live_epoch == Some(shared.http_replay_epoch))
    }

    pub fn caught_up(&self) -> bool {
        let shared = lock(&self.shared);
        shared.caught_up
            && !shared.needs_checkpoint
            && !shared.gap_repair
            && shared.refresh_completed >= shared.refresh_requested
            && self.queue_read_settled()
    }

    /// The room's last-64-messages sidecar, when this session fetched one
    /// because its checkpoint was large. A sealed envelope, not JSON: open it
    /// with the group key before parsing. It is a preview only and never
    /// replaces the doc.
    pub fn tail(&self) -> Option<Arc<Vec<u8>>> {
        lock(&self.tail).clone()
    }

    pub fn stats(&self) -> ChatStatsSnapshot {
        use std::sync::atomic::Ordering::Relaxed;
        let shared = lock(&self.shared);
        let server = shared.server.unwrap_or(wire::StateHeader {
            head_seq: 0,
            seq_floor: 0,
            checkpoint_seq: 0,
            checkpoint_size: 0,
            row_count: 0,
            row_bytes: 0,
        });
        ChatStatsSnapshot {
            connected: self.flags.connected.load(Relaxed),
            server_known: shared.server.is_some(),
            cursor: shared.cursor,
            // The server's honest view — deliberately NOT clamped to the
            // cursor: cursor > headSeq is the reset signal and must stay
            // visible to the observability surface, not be masked by it.
            head_seq: server.head_seq,
            seq_floor: server.seq_floor,
            checkpoint_seq: server.checkpoint_seq,
            checkpoint_size: server.checkpoint_size,
            row_count: server.row_count,
            row_bytes: server.row_bytes,
            pending_pushes: shared.pending.len() as u64,
            unreadable_rows: shared.unreadable_rows,
            rejoins: self.flags.rejoins.load(Relaxed),
            disconnects: self.flags.disconnects.load(Relaxed),
            rejected: self.flags.rejected.load(Relaxed),
            server_resets: self.flags.server_resets.load(Relaxed),
        }
    }

    /// Leave cleanly and stop the actor.
    pub async fn shutdown(mut self) {
        let _ = self.shutdown.send(true);
        // Retain abort ownership while awaiting: cancelling this future must
        // still run Drop with the actor handle, rather than detach the actor.
        if let Some(task) = self.task.as_mut() {
            let _ = task.await;
        }
        self.task.take();
        // A fallback pull may still be importing after the socket actor exits.
        // Join its cancellation before the host takes its final snapshot.
        let offline = lock(&self.offline_task).take();
        if let Some(task) = offline {
            task.abort();
            let _ = task.await;
        }
    }
}

impl Drop for ChatClient {
    fn drop(&mut self) {
        if let Some(task) = lock(&self.offline_task).take() {
            task.abort();
        }
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

// ── the actor ───────────────────────────────────────────────────────────────

struct Actor {
    shared: Arc<Mutex<Shared>>,
    sink: Arc<dyn ChatDocSink>,
    fetcher: Arc<dyn CheckpointFetcher>,
    device_id: String,
    connector: Arc<dyn BinConnector>,
    tuning: ChatTuning,
    events: broadcast::Sender<ChatEvent>,
    shutdown: watch::Receiver<bool>,
    nudge_rx: mpsc::Receiver<()>,
    probe_rx: mpsc::Receiver<()>,
    redial_rx: mpsc::Receiver<()>,
    presence_rx: mpsc::Receiver<(i64, Vec<u8>)>,
    flags: Arc<Flags>,
    /// Once-per-actor cursor amnesty (see run_session): a cursor above the
    /// room's checkpoint is re-verified by refetching the rows above it.
    cursor_amnesty_done: Arc<std::sync::atomic::AtomicBool>,
    /// Plain-HTTPS pull/push (None = socket-only: tests, dev bearers).
    transport: Option<Arc<dyn ChatTransport>>,
    offline_task: Arc<Mutex<Option<tokio::task::JoinHandle<()>>>>,
    /// One offline sync in flight at a time.
    sync_busy: Arc<std::sync::atomic::AtomicBool>,
    /// One checkpoint download at a time, held until it's imported: the bootstrap
    /// pull and the first socket both find the same checkpoint missing.
    checkpoint_gate: Arc<tokio::sync::Mutex<()>>,
    /// Some: ask for the relay layer, and hand its frames here.
    relay: Option<crate::chat_relay::RelayHandle>,
    /// The group's key, when this device is paired: every payload that
    /// crosses the wire is sealed with it and nothing else (`crates/sync/src/cipher.rs`).
    /// `None` (an unpaired device, dev mode) means the payloads travel in the
    /// clear, as they did before pairing existed.
    group_key: Option<Arc<dyn GroupKeySource>>,
    /// The chat this room carries. Sealed rows carry it in their AAD, so the
    /// relay cannot move a row into another chat (empty: a test client, or a
    /// URL that names no chat — such a client seals unbound, as before).
    room: String,
    /// False until the first backfill of THIS client instance completes.
    /// (Continuity is instance-scoped: a host that restores an older doc
    /// snapshot must construct a fresh `ChatClient` — C3 wiring contract.)
    /// The first
    /// backfill must NOT exclude own rows: after a restart the pending queue
    /// is gone, and a restored-backup/copied-device doc may be missing its
    /// own post-backup writes — they exist only on the server. Loro
    /// re-import of rows the doc does hold is a no-op, so redownloading own
    /// bytes once is pure safety. Same-process reconnects have queue
    /// continuity and skip them (the reconnect-after-offline-work path the
    /// spec optimizes).
    resumed: bool,
    /// See [`ChatClient::tail`].
    tail: Arc<Mutex<Option<Arc<Vec<u8>>>>>,
}

enum SessionEnd {
    Reconnect,
    Stop,
}

/// How a backoff wait ended.
enum Waited {
    Elapsed,
    /// System wake or a sibling dial succeeded: redial NOW on fresh backoff.
    Woke,
    Shutdown,
}

/// Open a room's row, bound to the chat it came from, with the version-1
/// fallback for rows written before contexts existed.
fn open_row_payload(
    source: Option<&dyn GroupKeySource>,
    room: &str,
    bytes: &[u8],
) -> Result<Vec<u8>, crate::cipher::CipherError> {
    let context = crate::cipher::chat2_row_context(room);
    match crate::cipher::open_with_context(source, &context, bytes) {
        Err(crate::cipher::CipherError::Malformed) if crate::cipher::is_sealed(bytes) => {
            crate::cipher::open_with(source, bytes)
        }
        other => other,
    }
}

/// [`open_row_payload`] for the room's checkpoint: bound to the chat and the
/// sequence it covers, so an older checkpoint cannot be served as a newer one.
fn open_checkpoint_payload(
    source: Option<&dyn GroupKeySource>,
    room: &str,
    seq_covered: u64,
    bytes: &[u8],
) -> Result<Vec<u8>, crate::cipher::CipherError> {
    let context = crate::cipher::chat2_checkpoint_context(room, seq_covered);
    match crate::cipher::open_with_context(source, &context, bytes) {
        Err(crate::cipher::CipherError::Malformed) if crate::cipher::is_sealed(bytes) => {
            crate::cipher::open_with(source, bytes)
        }
        other => other,
    }
}

impl Actor {
    /// Seal a payload for the wire, bound to this room. Without a group key
    /// it passes through unchanged (an unpaired device, dev mode).
    fn seal(&self, bytes: &[u8]) -> Result<Vec<u8>, SyncError> {
        let context = crate::cipher::chat2_row_context(&self.room);
        crate::cipher::seal_with_context(self.group_key.as_deref(), &context, bytes)
            .map_err(|err| SyncError::Protocol(format!("chat2: seal failed: {err}")))
    }

    /// Open a row that arrived.
    ///
    /// A payload that isn't a sealed envelope is a protocol error, never a
    /// fallback: in a paired group every payload is sealed, so accepting a
    /// plain one would put content on the wire in the clear — and a device
    /// that cannot read what the room holds would silently diverge.
    ///
    /// Rows sealed before contexts existed (version 1) still open: the
    /// upgrade must not orphan a room's history. New rows are version 2 and
    /// bound to this room.
    fn open(&self, bytes: &[u8]) -> Result<Vec<u8>, SyncError> {
        open_row_payload(self.group_key.as_deref(), &self.room, bytes)
            .map_err(|err| SyncError::Protocol(format!("chat2: open failed: {err}")))
    }

    /// Open the room's checkpoint: bound to this chat and the sequence it
    /// covers, so an older checkpoint cannot be served as a newer one.
    /// (Version-1 checkpoints still open, as rows do.)
    fn open_checkpoint(&self, bytes: &[u8], seq_covered: u64) -> Result<Vec<u8>, SyncError> {
        open_checkpoint_payload(self.group_key.as_deref(), &self.room, seq_covered, bytes)
            .map_err(|err| SyncError::Protocol(format!("chat2: open failed: {err}")))
    }

    /// A row this device cannot open.
    ///
    /// Tearing the session down over one was the worst possible answer: the
    /// row is unreadable whatever we do, the session died before the room's
    /// real content could be read, and the redial that followed came back
    /// at 250 ms, found the same row, and died again — a loop that never
    /// healed and never let the cursor move, so the room's content never
    /// arrived either.
    ///
    /// So the row is skipped: it is counted, and the cursor walks past it
    /// (the contiguity rule then reads "every row ≤ cursor is in the doc or
    /// is known unreadable"). A run of them means this device's key and the
    /// room's key disagree — worth saying out loud, but not worth losing the
    /// room over.
    fn skip_unreadable_row(&self, seq: u64) {
        note_unreadable_row(&self.shared, seq);
    }

    async fn run(mut self, ready: oneshot::Sender<Result<(), SyncError>>) {
        let mut ready = Some(ready);
        let mut backoff = BACKOFF_BASE;
        // Pull-first bootstrap (see registry.rs run): with an HTTPS
        // transport, construction resolves immediately and an HTTP pull
        // converges the doc in ~1 RTT while the socket spends its 4+.
        if self.transport.is_some() {
            if let Some(ready) = ready.take() {
                let _ = ready.send(Ok(()));
            }
            self.spawn_offline_sync();
        }
        // Suspend/resume and sibling-dial successes are EVENTS that end a
        // backoff wait immediately (see room.rs) — without them a recovered
        // network still waited out the full accumulated delay.
        let mut wake = crate::wake::subscribe();
        let mut online = crate::wake::subscribe_online();
        let mut path = crate::wake::subscribe_path();
        loop {
            if *self.shutdown.borrow() {
                return;
            }
            if crate::wake::is_resting() {
                tokio::select! {
                    _ = crate::wake::until_awake() => {}
                    _ = self.shutdown.changed() => {}
                }
                continue;
            }
            let attempt = self
                .flags
                .dial_seq
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                + 1;
            // This dial is the fresh socket any redial asked for so far. Left in
            // the channel, such a request would end the session it joins.
            while self.redial_rx.try_recv().is_ok() {}
            tracing::info!(attempt, "chat2 dialing");
            let dial = tokio::select! {
                result = tokio::time::timeout(CONNECT_TIMEOUT, self.connector.connect()) => result,
                _ = self.shutdown.changed() => {
                    tracing::info!(attempt, "chat2 stopped while dialing");
                    return;
                }
            };
            let pipe = match dial {
                Ok(Ok(pipe)) => pipe,
                Ok(Err(err)) => {
                    if let Some(ready) = ready.take() {
                        let _ = ready.send(Err(err));
                        return; // first join failed: caller owns the retry
                    }
                    tracing::warn!(error = %err, attempt, "chat2 dial failed; backing off");
                    self.flags.failed_dials.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    self.spawn_offline_sync();
                    match self
                        .wait_backoff(&mut wake, &mut online, &mut path, backoff, true)
                        .await
                    {
                        Waited::Shutdown => return,
                        Waited::Woke => backoff = BACKOFF_BASE,
                        Waited::Elapsed => backoff = (backoff * 2).min(BACKOFF_CAP),
                    }
                    continue;
                }
                Err(_) => {
                    if let Some(ready) = ready.take() {
                        let _ = ready.send(Err(SyncError::WebSocket("connect timeout".into())));
                        return;
                    }
                    tracing::warn!(attempt, "chat2 dial timed out; backing off");
                    self.flags.failed_dials.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    self.spawn_offline_sync();
                    match self
                        .wait_backoff(&mut wake, &mut online, &mut path, backoff, true)
                        .await
                    {
                        Waited::Shutdown => return,
                        Waited::Woke => backoff = BACKOFF_BASE,
                        Waited::Elapsed => backoff = (backoff * 2).min(BACKOFF_CAP),
                    }
                    continue;
                }
            };

            tracing::info!(attempt, "chat2 dialed; joining");
            let session_started = tokio::time::Instant::now();
            // Cover the whole session, including backpressured sends, HELLO
            // and row backfill. A peer need not close or reach a deadline for
            // shutdown to complete. The clone avoids borrowing self twice.
            let mut shutdown = self.shutdown.clone();
            let end = tokio::select! {
                biased;
                _ = shutdown.wait_for(|stop| *stop) => SessionEnd::Stop,
                _ = crate::wake::until_resting() => SessionEnd::Reconnect,
                end = self.run_session(pipe, &mut ready) => end,
            };
            match end {
                SessionEnd::Stop => {
                    tracing::info!("chat2 stopped");
                    return;
                }
                SessionEnd::Reconnect => {
                    use std::sync::atomic::Ordering::Relaxed;
                    // Only a session that joined AND stayed healthy for a
                    // while earns a fresh backoff. Reset-on-join alone let a
                    // connect-and-die socket hot-loop at 250ms forever;
                    // without any reset, ~7 flaps pinned every future
                    // reconnect at the cap for the life of the client.
                    let joined = self.flags.connected.swap(false, Relaxed);
                    self.flags.room_answer.store(ROOM_NO_ANSWER, std::sync::atomic::Ordering::Release);
                    if !joined {
                        self.flags.failed_dials.fetch_add(1, Relaxed);
                    }
                    if joined {
                        let mut shared = lock(&self.shared);
                        shared.http_replay_epoch = shared.http_replay_epoch.wrapping_add(1);
                    }
                    self.flags.disconnects.fetch_add(1, Relaxed);
                    let _ = self.events.send(ChatEvent::Disconnected);
                    if ready.is_some() {
                        if let Some(ready) = ready.take() {
                            let _ = ready
                                .send(Err(SyncError::Protocol("chat2 handshake failed".into())));
                        }
                        return;
                    }
                    if joined && session_started.elapsed() >= STABLE_RESET {
                        backoff = BACKOFF_BASE;
                    }
                    tracing::info!(joined, backoff_ms = backoff.as_millis() as u64, "chat2 session ended; reconnecting");
                    self.spawn_offline_sync();
                    // A session that joined and then broke is not a network
                    // problem: a sibling's successful dial says nothing
                    // about it, so it neither cuts the wait nor clears the
                    // penalty. (Letting it did: the room redialed at 250 ms
                    // for as long as any sibling kept dialling.)
                    let forgive_on_wake = !joined;
                    match self
                        .wait_backoff(&mut wake, &mut online, &mut path, backoff, forgive_on_wake)
                        .await
                    {
                        Waited::Shutdown => return,
                        Waited::Woke => {
                            if forgive_on_wake {
                                backoff = BACKOFF_BASE;
                            } else {
                                backoff = (backoff * 2).min(BACKOFF_CAP);
                            }
                        }
                        Waited::Elapsed => backoff = (backoff * 2).min(BACKOFF_CAP),
                    }
                }
            }
        }
    }

    /// Sleep out one backoff, cut short by system wake, a sibling dial
    /// success, or shutdown. While the OS reports no network path, the wait
    /// parks on the event buses (with a coarse safety timer) instead of
    /// burning dial attempts that cannot succeed.
    ///
    /// `forgive_on_wake` says whether the last failure was a NETWORK one
    /// (a dial that never got through). Only then does a sibling's
    /// successful dial — which says the network is fine, not that our
    /// failure was a fluke — cut the wait short and clear the penalty.
    /// A session that JOINED and then broke is not a network problem, and
    /// letting every sibling's dial clear its penalty is what let a
    /// connect-and-die room hot-loop at 250 ms for as long as any sibling
    /// kept dialling.
    async fn wait_backoff(
        &mut self,
        wake: &mut tokio::sync::broadcast::Receiver<()>,
        online: &mut tokio::sync::broadcast::Receiver<()>,
        path: &mut tokio::sync::broadcast::Receiver<()>,
        wait: Duration,
        forgive_on_wake: bool,
    ) -> Waited {
        // Drain stale events: only wakes/successes DURING this wait count,
        // or our own last dial would cut every wait to zero.
        while wake.try_recv().is_ok() {}
        while online.try_recv().is_ok() {}
        while path.try_recv().is_ok() {}
        let offline = crate::wake::path_is_offline();
        let wait = if offline {
            wait.max(OFFLINE_PARK_RECHECK)
        } else {
            wait
        };
        tracing::debug!(wait_ms = wait.as_millis() as u64, offline, "chat2 backing off");
        // One deadline for the whole wait: a wake that is ignored must not
        // restart the clock.
        let deadline = tokio::time::Instant::now() + wait + retry_jitter(wait / 4);
        let waited = loop {
            tokio::select! {
                _ = tokio::time::sleep_until(deadline) => break Waited::Elapsed,
                res = wake.recv() => {
                    if res.is_err() {
                        // The bus is gone: nothing will wake us again, and a
                        // closed channel would spin this loop.
                        break if forgive_on_wake { Waited::Woke } else { Waited::Elapsed };
                    }
                    // The system woke: the network really did move, so try
                    // now — but the penalty for the failure that just
                    // happened still stands (the caller decides).
                    tokio::time::sleep(retry_jitter(BACKOFF_BASE)).await;
                    break Waited::Woke;
                }
                res = path.recv() => {
                    if res.is_err() {
                        break if forgive_on_wake { Waited::Woke } else { Waited::Elapsed };
                    }
                    // The OS path came back: the network really did move, so
                    // retry now and forgive the penalty.
                    tokio::time::sleep(retry_jitter(BACKOFF_BASE)).await;
                    break Waited::Woke;
                }
                res = online.recv() => {
                    if res.is_err() {
                        break if forgive_on_wake { Waited::Woke } else { Waited::Elapsed };
                    }
                    if !forgive_on_wake {
                        // A sibling's successful dial says the NETWORK is
                        // fine — not that this client's last failure was a
                        // fluke. A session that joined and broke is not a
                        // network problem, so this event must not turn it
                        // into a retry-every-250ms loop.
                        continue;
                    }
                    tokio::time::sleep(retry_jitter(BACKOFF_BASE)).await;
                    break Waited::Woke;
                }
                _ = self.shutdown.changed() => {
                    if *self.shutdown.borrow() {
                        break Waited::Shutdown;
                    } else {
                        break Waited::Elapsed;
                    }
                }
            }
        };
        tracing::debug!(woke = matches!(waited, Waited::Woke), stopped = matches!(waited, Waited::Shutdown), "chat2 backoff over");
        waited
    }

    async fn run_session(
        &mut self,
        mut pipe: BinPipe,
        ready: &mut Option<oneshot::Sender<Result<(), SyncError>>>,
    ) -> SessionEnd {
        use std::sync::atomic::Ordering::Relaxed;

        // ── hello / state ───────────────────────────────────────────────────
        {
            let mut shared = lock(&self.shared);
            shared.replaying_gap = false;
            shared.rows_req_outstanding = false;
        }
        let cursor = lock(&self.shared).cursor;
        let (gen_hint, relaying_hint) = self.relay.as_ref().map_or((None, None), |relay| relay.hello());
        let hello = wire::encode(
            frame_type::HELLO,
            &wire::HelloHeader {
                cursor,
                device: &self.device_id,
                relay: self.relay.is_some().then_some(1),
                room_gen: gen_hint,
                relaying: relaying_hint,
            },
            &[],
        );
        if pipe.tx.send(hello).await.is_err() {
            return SessionEnd::Reconnect;
        }
        let state = tokio::time::timeout(HELLO_DEADLINE, async {
            loop {
                let bytes = pipe.rx.recv().await?;
                let Some(frame) = wire::decode(&bytes) else {
                    tracing::warn!("chat2: bad frame during handshake");
                    return None;
                };
                if frame.kind == frame_type::STATE {
                    return Some(frame);
                }
                // Stale broadcast before our state: skip.
            }
        })
        .await;
        let Ok(Some(state_frame)) = state else {
            tracing::warn!("chat2: no state frame within deadline");
            return SessionEnd::Reconnect;
        };
        let Ok(state) = serde_json::from_value::<wire::StateHeader>(state_frame.header.clone())
        else {
            tracing::warn!("chat2: malformed state header");
            return SessionEnd::Reconnect;
        };
        lock(&self.shared).server = Some(state);
        {
            let mut shared = lock(&self.shared);
            shared.replaying_gap = false;
            shared.rows_req_outstanding = false;
        }
        self.flags.failed_dials.store(0, Relaxed);
        self.flags.socketless.store(false, Relaxed);
        {
            // A checkpoint the parked row hasn't tried yet may fill its gap.
            let mut shared = lock(&self.shared);
            if shared.room_frontier != state_frame.payload {
                shared.room_frontier = state_frame.payload.to_vec();
                shared.parked_checkpoint_tried = false;
            }
        }
        self.flags.room_relay_dirty.store(
            state_frame.header["relayDirty"].as_u64() == Some(1),
            std::sync::atomic::Ordering::Release,
        );
        // The room's answer, not ours, decides the layer: a room without it
        // leaves this session on stored rows.
        let mut relay_out: Option<mpsc::Receiver<Vec<u8>>> = None;
        let mut relay_events = None;
        if let Some(relay) = &self.relay {
            let offered = state_frame.header["relay"].as_u64() == Some(1);
            self.flags.room_answer.store(
                if offered { ROOM_HAS_LAYER } else { ROOM_NO_LAYER },
                std::sync::atomic::Ordering::Release,
            );
            {
                let mut shared = lock(&self.shared);
                shared.relay_session = offered;
                if !offered {
                    shared.relay_parked = false;
                }
            }
            if offered {
                if state_frame.header["legacyPeers"].as_u64().unwrap_or(0) > 0 {
                    relay.legacy_peer();
                }
                let (tx, rx) = mpsc::channel(crate::chat_relay::PATH_QUEUE);
                relay.room_up(tx);
                relay_out = Some(rx);
                relay_events = Some(relay.events());
            }
        }
        // Server behind our cursor = the room was reset/wiped. Detect on the
        // RAW persisted cursor, BEFORE the amnesty below rewrites it —
        // plan_catch_up treats the cursor as fresh; SURFACE the signal too:
        // the host's re-seed recovery (chat-room.ts /reset) hangs off this
        // event, and masking it was exactly how the s2 wedge class stayed
        // invisible.
        if lock(&self.shared).cursor > state.head_seq {
            self.sink.reset_cursor(0);
            self.flags.server_resets.fetch_add(1, Relaxed);
            tracing::warn!(
                cursor = lock(&self.shared).cursor,
                head_seq = state.head_seq,
                "chat2: server lost state (headSeq < cursor) — treating as \
                 fresh; host should re-seed via checkpoint"
            );
            let _ = self.events.send(ChatEvent::ServerReset);
        }
        apply_cursor_amnesty(
            &self.shared,
            self.sink.as_ref(),
            &state,
            &self.cursor_amnesty_done,
        );
        let cursor = lock(&self.shared).cursor;
        tracing::info!(
            relay = self.relay.is_some() && lock(&self.shared).relay_session,
            head_seq = state.head_seq,
            "chat2 joined"
        );
        self.flags.connected.store(true, Relaxed);
        if ready.is_none() {
            self.flags.rejoins.fetch_add(1, Relaxed);
        }
        let _ = self.events.send(ChatEvent::Connected);

        // ── catch-up: checkpoint precision + row backfill ───────────────────
        // Same presence rule as `plan_catch_up`: SIZE, not seq — a seeded
        // room's checkpoint covers seq 0 (see the decision-table test).
        let (repair_causal_history, repair_generation) = {
            let shared = lock(&self.shared);
            (shared.needs_checkpoint, shared.causal_gap_generation)
        };
        let contained = state.checkpoint_size == 0
            || (!repair_causal_history && self.sink.contains_frontier(&state_frame.payload));
        let deferred = !contained && !repair_causal_history && self.sink.relay_defer_checkpoint();
        {
            let mut shared = lock(&self.shared);
            shared.checkpoint_deferred = deferred;
            // This doc holds that checkpoint, so reading it can't fill any gap.
            if self.relay.is_some() && contained && state.checkpoint_size > 0 {
                shared.parked_checkpoint_tried = true;
            }
        }
        let plan = plan_catch_up(cursor, &state, contained || deferred);
        // Long-catch-up first screen: the tail sidecar is small and holds the
        // LAST messages, so fetching it in parallel lets a reader paint the
        // conversation's visible end while the checkpoint/rows stream in. It
        // never touches the doc — the real rows are authoritative.
        if matches!(plan, CatchUpPlan::CheckpointThenRows { .. })
            && state.checkpoint_size >= TAIL_PREVIEW_MIN
            && let Some(transport) = self.transport.clone()
        {
            let slot = self.tail.clone();
            tokio::spawn(async move {
                match transport.fetch_tail().await {
                    Ok(Some(bytes)) if !bytes.is_empty() => {
                        *lock(&slot) = Some(Arc::new(bytes));
                    }
                    Ok(_) => {}
                    Err(err) => {
                        tracing::debug!(error = %err, "chat2: tail sidecar unavailable");
                    }
                }
            });
        }
        let after = match plan {
            CatchUpPlan::RowsOnly { after } => after,
            CatchUpPlan::CheckpointThenRows { after } => after,
        };
        // The plan's `after` IS the cursor now — down (server reset / amnesty
        // already applied) or UP (a contained checkpoint covers the skipped
        // span). Without the raise, the backfill's first row (`after + 1`)
        // reads as a contiguity gap against a stale lower cursor.
        lock(&self.shared).cursor = after;
        // Rows request goes out BEFORE any checkpoint fetch: the row backfill
        // streams over the socket while the checkpoint downloads over HTTP in
        // parallel, instead of serializing download → request → backfill. On
        // a thin link the checkpoint download IS the join time, and every
        // byte of it used to push the row stream (and "ready") back by that
        // much. Rows received mid-fetch are buffered and applied after the
        // checkpoint imports — row seqs are all > checkpointSeq, so ordering
        // is preserved, and the persisted cursor can't advance past state it
        // doesn't contain because nothing applies until the import lands.
        let refresh_ticket = lock(&self.shared).refresh_requested;
        let rows_req = wire::encode(
            frame_type::ROWS_REQ,
            &wire::RowsReqHeader {
                after,
                // First backfill of this process redownloads own rows (see
                // `Actor::resumed`); reconnects skip them.
                exclude_own: self.resumed && !repair_causal_history,
            },
            &[],
        );
        if pipe.tx.send(rows_req).await.is_err() {
            return SessionEnd::Reconnect;
        }
        // Pending pushes ALSO go before catch-up completes: the server's
        // batchId dedupe makes replays no-ops and rows are CRDT-commutative,
        // so a message written on a dead network flushes ~2 RTTs after the
        // socket lands instead of waiting out a whole checkpoint download +
        // backfill ("typing works even when load doesn't").
        let mut in_flight = HashSet::new();
        if !self.push_pending(&mut pipe, &mut in_flight).await {
            return SessionEnd::Reconnect;
        }
        let mut buffered: Vec<wire::WireFrame> = Vec::new();
        if let CatchUpPlan::CheckpointThenRows { .. } = plan {
            tracing::info!(
                checkpoint_seq = state.checkpoint_seq,
                checkpoint_size = state.checkpoint_size,
                "chat2: fetching checkpoint (rows streaming in parallel)"
            );
            // Deadline + shutdown-interruptible: a hung fetch (half-open
            // TCP, stalled link) must neither pin the actor forever nor
            // block `shutdown()`. The fetch is Range-resumable, so the
            // redial retries from wherever the bytes stopped. The socket is
            // drained (into the buffer) for the whole fetch so backpressure
            // can't stall the server's row stream.
            let fetch = fetch_once(
                self.checkpoint_gate.clone(),
                self.fetcher.clone(),
                self.sink.clone(),
                state_frame.payload.to_vec(),
                repair_causal_history,
            );
            tokio::pin!(fetch);
            let deadline = tokio::time::sleep(CHECKPOINT_FETCH_DEADLINE);
            tokio::pin!(deadline);
            let (gate, bytes) = loop {
                tokio::select! {
                    fetched = &mut fetch => match fetched {
                        Ok(fetched) => break fetched,
                        Err(err) => {
                            tracing::warn!(error = %err, "chat2: checkpoint fetch failed");
                            return SessionEnd::Reconnect;
                        }
                    },
                    _ = &mut deadline => {
                        tracing::warn!("chat2: checkpoint fetch timed out; redialing");
                        return SessionEnd::Reconnect;
                    }
                    _ = self.shutdown.changed() => return SessionEnd::Stop,
                    // The relay layer's frames don't wait on the checkpoint: on a
                    // relay chat, they are the catch-up.
                    out = recv_relay(&mut relay_out) => match out {
                        Some(frame) => {
                            log_relay_out(&frame, "checkpoint");
                            if pipe.tx.send(frame).await.is_err() {
                                return SessionEnd::Reconnect;
                            }
                        }
                        None => relay_out = None,
                    },
                    inbound = pipe.rx.recv() => match inbound {
                        Some(raw) => match wire::decode(&raw) {
                            Some(frame) => buffered.push(frame),
                            None => {
                                tracing::warn!("chat2: unparseable frame during checkpoint fetch");
                                return SessionEnd::Reconnect;
                            }
                        },
                        None => return SessionEnd::Reconnect,
                    }
                }
            };
            // The checkpoint is the whole chat's bytes: it arrives sealed,
            // and a checkpoint this device cannot open is not imported.
            // It is also not fatal: the checkpoint is sealed under the same
            // key as the rows, so a device that cannot open it cannot open
            // them either, and ending the session here is the 250 ms
            // reconnect loop (the one an unreadable row used to cause). Skip
            // it and let the rows carry the catch-up — but do NOT advance
            // the cursor over content this device never read.
            let mut checkpoint_imported = true;
            if let Some(bytes) = bytes {
                match self.open_checkpoint(&bytes, state.checkpoint_seq) {
                    Ok(bytes) => {
                        if let Err(err) = self.sink.apply_checkpoint(&bytes, state.checkpoint_seq) {
                            tracing::warn!(error = %err, "chat2: checkpoint import failed");
                            return SessionEnd::Reconnect;
                        }
                    }
                    Err(_) => {
                        tracing::error!(
                            "chat2: a checkpoint arrived that this device cannot open; skipped"
                        );
                        checkpoint_imported = false;
                    }
                }
            }
            drop(gate);
            let mut shared = lock(&self.shared);
            if checkpoint_imported {
                shared.cursor = shared.cursor.max(state.checkpoint_seq);
            }
            // A row still parked after this can't be helped by reading it again.
            if self.relay.is_some() {
                shared.parked_checkpoint_tried = true;
            }
            drop(shared);
            let _ = self.events.send(ChatEvent::Applied);
        }
        // A new full catch-up may resolve a prior causal gap. Imports below
        // re-arm repair if any history is still missing.
        {
            let mut shared = lock(&self.shared);
            if shared.causal_gap_generation == repair_generation {
                shared.needs_checkpoint = false;
            }
        }
        // Frames buffered during the fetch replay first, then the live socket
        // finishes the backfill — one pass, same ROWS_DONE terminator either
        // way.
        let mut head_seq: Option<u64> = None;
        for frame in buffered.drain(..) {
            if head_seq.is_none() && frame.kind == frame_type::ROWS_DONE {
                let Ok(done) = serde_json::from_value::<wire::RowsDoneHeader>(frame.header) else {
                    return SessionEnd::Reconnect;
                };
                head_seq = Some(done.head_seq);
                continue; // frames after ROWS_DONE are steady-state; keep them
            }
            if !self.handle_frame_with_replay(frame, head_seq.is_none()) {
                return SessionEnd::Reconnect;
            }
        }
        let head_seq = match head_seq {
            Some(seq) => seq,
            None => {
                let backfill = tokio::time::timeout(BACKFILL_DEADLINE, async {
                    let mut pages = 0u32;
                    loop {
                        // Nor on the backfill: a host that has just rejoined is
                        // waiting for this device's announce and sync request.
                        let bytes = tokio::select! {
                            inbound = pipe.rx.recv() => inbound?,
                            out = recv_relay(&mut relay_out) => {
                                match out {
                                    Some(frame) => {
                                        log_relay_out(&frame, "backfill");
                                        pipe.tx.send(frame).await.ok()?
                                    }
                                    None => relay_out = None,
                                }
                                continue;
                            }
                        };
                        let Some(frame) = wire::decode(&bytes) else {
                            return None;
                        };
                        match frame.kind {
                            frame_type::ROWS_DONE => {
                                let done: wire::RowsDoneHeader =
                                    serde_json::from_value(frame.header).ok()?;
                                if done.truncated {
                                    // The room capped this page; the next one
                                    // starts at the honest cursor. Bounded so
                                    // a page that never moves the cursor (a
                                    // row over the cap on an old relay) ends
                                    // in a redial, not a tight loop.
                                    pages += 1;
                                    if pages > MAX_BACKFILL_PAGES {
                                        return None;
                                    }
                                    let after = lock(&self.shared).cursor;
                                    let req = wire::encode(
                                        frame_type::ROWS_REQ,
                                        &wire::RowsReqHeader {
                                            after,
                                            exclude_own: false,
                                        },
                                        &[],
                                    );
                                    if pipe.tx.send(req).await.is_err() {
                                        return None;
                                    }
                                    continue;
                                }
                                return Some(done.head_seq);
                            }
                            _ => {
                                if !self.handle_frame_with_replay(frame, true) {
                                    return None;
                                }
                            }
                        }
                    }
                })
                .await;
                let Ok(Some(seq)) = backfill else {
                    tracing::warn!("chat2: backfill did not complete");
                    return SessionEnd::Reconnect;
                };
                seq
            }
        };
        self.resumed = true;
        if let Some(ready) = ready.take() {
            let _ = ready.send(Ok(()));
        }
        if !lock(&self.shared).needs_checkpoint {
            let mut shared = lock(&self.shared);
            shared.caught_up = true;
            if !shared.gap_repair && (shared.cursor >= head_seq || shared.relay_parked) {
                shared.refresh_completed = shared.refresh_completed.max(refresh_ticket);
            }
            drop(shared);
            let _ = self.events.send(ChatEvent::CaughtUp { head_seq });
        }

        // ── steady state ────────────────────────────────────────────────────
        let mut last_frame = tokio::time::Instant::now();
        let mut probe_deadline: Option<tokio::time::Instant> = None;
        // Row-gap repairs this session (see `Shared::gap_repair`): a live
        // frame during the backfill above may already have flagged one.
        let mut gap_repairs = 0u32;
        let mut refresh_in_flight: Option<(u64, tokio::time::Instant)> = None;
        let mut refresh_gap_deadline = None;
        let mut park_wait = lock(&self.shared).park_wait.unwrap_or(RELAY_PARK_RECHECK);
        let mut park_recheck = tokio::time::Instant::now();
        if !self.maybe_repair_gap(&mut pipe, &mut gap_repairs).await {
            return SessionEnd::Reconnect;
        }
        loop {
            // Serialize wake reads with gap repair. An older ROWS_DONE must
            // never acknowledge a newer wake, even when wakes coalesce.
            let (refresh, waiting_on_gap) = {
                let shared = lock(&self.shared);
                let pending = refresh_in_flight.is_none()
                    && shared.refresh_requested > shared.refresh_completed;
                (
                    (pending && !shared.rows_req_outstanding)
                        .then_some((shared.refresh_requested, shared.cursor)),
                    pending && shared.rows_req_outstanding,
                )
            };
            if waiting_on_gap {
                refresh_gap_deadline
                    .get_or_insert_with(|| tokio::time::Instant::now() + BACKFILL_DEADLINE);
            } else {
                refresh_gap_deadline = None;
            }
            if let Some((ticket, after)) = refresh {
                {
                    let mut shared = lock(&self.shared);
                    shared.rows_req_outstanding = true;
                    shared.rows_truncated_at = after;
                }
                let request = wire::encode(
                    frame_type::ROWS_REQ,
                    &wire::RowsReqHeader {
                        after,
                        exclude_own: false,
                    },
                    &[],
                );
                if pipe.tx.send(request).await.is_err() {
                    return SessionEnd::Reconnect;
                }
                refresh_in_flight = Some((ticket, tokio::time::Instant::now() + BACKFILL_DEADLINE));
            }
            let refresh_deadline = refresh_in_flight
                .map(|(_, at)| at)
                .or(refresh_gap_deadline)
                .unwrap_or_else(|| tokio::time::Instant::now() + Duration::from_secs(86_400));
            let quiet_probe_at = last_frame + self.tuning.probe_quiet;
            let deadline_at = probe_deadline
                .unwrap_or_else(|| tokio::time::Instant::now() + Duration::from_secs(86_400));
            let retry_at = lock(&self.shared)
                .retry_at
                .unwrap_or_else(|| tokio::time::Instant::now() + Duration::from_secs(86_400));
            tokio::select! {
                frame = pipe.rx.recv() => {
                    let Some(bytes) = frame else {
                        return SessionEnd::Reconnect;
                    };
                    last_frame = tokio::time::Instant::now();
                    probe_deadline = None;
                    let Some(frame) = wire::decode(&bytes) else {
                        tracing::warn!("chat2: unparseable frame");
                        return SessionEnd::Reconnect;
                    };
                    let refreshed_head = if frame.kind == frame_type::ROWS_DONE {
                        serde_json::from_value::<wire::RowsDoneHeader>(frame.header.clone()).ok()
                    } else {
                        None
                    };
                    if !self.handle_frame(frame) {
                        return SessionEnd::Reconnect;
                    }
                    if let Some(done) = refreshed_head {
                        if done.truncated {
                            // More pages of the SAME contiguous run follow.
                            // Keep the wake ticket (the catch-up is not done)
                            // and give the next page its own deadline.
                            if let Some((_, at)) = refresh_in_flight.as_mut() {
                                *at = tokio::time::Instant::now() + BACKFILL_DEADLINE;
                            }
                        } else if let Some((ticket, _)) = refresh_in_flight.take() {
                            let mut shared = lock(&self.shared);
                            if (shared.cursor >= done.head_seq || shared.relay_parked)
                                && !shared.needs_checkpoint
                                && !shared.gap_repair
                            {
                                shared.refresh_completed = shared.refresh_completed.max(ticket);
                            } else if shared.cursor < done.head_seq {
                                // Missing rows use bounded gap repair, not an
                                // endless loop of fresh wake requests.
                                shared.gap_repair = true;
                                shared.row_gap_generation = shared.row_gap_generation.wrapping_add(1);
                            }
                        }
                    }
                    if !self.maybe_repair_gap(&mut pipe, &mut gap_repairs).await {
                        return SessionEnd::Reconnect;
                    }
                }
                _ = self.nudge_rx.recv() => {
                    if !self.push_pending(&mut pipe, &mut in_flight).await {
                        return SessionEnd::Reconnect;
                    }
                }
                frame = recv_relay(&mut relay_out) => {
                    if let Some(frame) = frame
                        && log_relay_out(&frame, "live")
                        && pipe.tx.send(frame).await.is_err()
                    {
                        return SessionEnd::Reconnect;
                    }
                }
                event = recv_relay_event(&mut relay_events) => {
                    // Something new from a peer may be what a parked row needs.
                    let applied = matches!(event, Ok(crate::chat_relay::RelayEvent::Applied));
                    if applied && lock(&self.shared).relay_parked {
                        park_recheck = park_recheck.min(tokio::time::Instant::now() + RELAY_PARK_RECHECK);
                        park_wait = RELAY_PARK_RECHECK;
                    }
                }
                _ = tokio::time::sleep_until(park_recheck), if lock(&self.shared).relay_parked => {
                    // The room may have taken a newer checkpoint since (a host making up
                    // for a rejected push), and only a hello says so: a session's rows
                    // requests never do. A parked row that's waited this long joins
                    // again. The checkpoint is fetched only if its frontier changed.
                    if park_wait >= PARKED_REHELLO {
                        lock(&self.shared).park_wait = Some((park_wait * 2).min(RELAY_PARK_RECHECK_MAX));
                        return SessionEnd::Reconnect;
                    }
                    if let Some(relay) = &self.relay {
                        relay.ask_peers();
                    }
                    let after = {
                        let mut shared = lock(&self.shared);
                        shared.relay_parked = false;
                        shared.replaying_gap = true;
                        shared.rows_req_outstanding = true;
                        shared.cursor
                    };
                    let request = wire::encode(
                        frame_type::ROWS_REQ,
                        &wire::RowsReqHeader { after, exclude_own: false },
                        &[],
                    );
                    if pipe.tx.send(request).await.is_err() {
                        return SessionEnd::Reconnect;
                    }
                    park_recheck = tokio::time::Instant::now() + park_wait;
                    park_wait = (park_wait * 2).min(RELAY_PARK_RECHECK_MAX);
                    lock(&self.shared).park_wait = Some(park_wait);
                }
                beat = self.presence_rx.recv() => {
                    if let Some((at, payload)) = beat {
                        let frame = wire::encode(
                            frame_type::PRESENCE,
                            &wire::PresenceOutHeader { at },
                            &payload,
                        );
                        if pipe.tx.send(frame).await.is_err() {
                            return SessionEnd::Reconnect;
                        }
                    }
                }
                _ = self.probe_rx.recv() => {
                    if !self.send_probe(&mut pipe, &mut probe_deadline).await {
                        return SessionEnd::Reconnect;
                    }
                }
                _ = tokio::time::sleep_until(refresh_deadline), if refresh_in_flight.is_some() || refresh_gap_deadline.is_some() => {
                    tracing::warn!("chat2: wake catch-up timed out; redialing");
                    return SessionEnd::Reconnect;
                }
                _ = self.redial_rx.recv() => {
                    tracing::info!("chat2: redial requested");
                    return SessionEnd::Reconnect;
                }
                // Transient (quota) rejection: probe with the HEAD batch on
                // a short clock (see `Shared::quota_blocked`); acks re-arm
                // the clock so the queue drains one-per-grant.
                _ = tokio::time::sleep_until(retry_at) => {
                    lock(&self.shared).retry_at = None;
                    if !self.push_head(&mut pipe).await {
                        return SessionEnd::Reconnect;
                    }
                }
                _ = tokio::time::sleep_until(quiet_probe_at) => {
                    if !self.send_probe(&mut pipe, &mut probe_deadline).await {
                        return SessionEnd::Reconnect;
                    }
                    last_frame = tokio::time::Instant::now();
                }
                _ = tokio::time::sleep_until(deadline_at) => {
                    tracing::warn!("chat2: probe unanswered past deadline; redialing");
                    return SessionEnd::Reconnect;
                }
                _ = self.shutdown.changed() => {
                    if *self.shutdown.borrow() {
                        return SessionEnd::Stop;
                    }
                }
            }
        }
    }

    async fn send_probe(
        &self,
        pipe: &mut BinPipe,
        probe_deadline: &mut Option<tokio::time::Instant>,
    ) -> bool {
        let frame = wire::encode(frame_type::PROBE, &serde_json::json!({}), &[]);
        if pipe.tx.send(frame).await.is_err() {
            return false;
        }
        if probe_deadline.is_none() {
            *probe_deadline = Some(tokio::time::Instant::now() + PROBE_DEADLINE);
        }
        true
    }

    /// Send only the queue's head batch — the quota-probe path.
    async fn push_head(&self, pipe: &mut BinPipe) -> bool {
        let push = lock(&self.shared).pending.front().cloned();
        let Some(push) = push else { return true };
        if !ensure_durable(&self.shared, self.sink.as_ref(), &push) {
            return false;
        }
        let Ok(bytes) = self.seal(&push.bytes) else {
            return false;
        };
        let frame = wire::encode(
            self.push_kind(),
            &wire::PushHeader {
                batch_id: &push.batch_id,
            },
            &bytes,
        );
        pipe.tx.send(frame).await.is_ok()
    }

    /// Stored rows, unless this session's room holds a queue for this device.
    fn push_kind(&self) -> u8 {
        use std::sync::atomic::Ordering::Relaxed;
        let queue = self.relay.as_ref().is_some_and(|relay| relay.queue_pushes());
        if queue && self.flags.room_answer.load(Relaxed) == ROOM_HAS_LAYER {
            frame_type::ENQUEUE
        } else {
            frame_type::PUSH
        }
    }

    /// One HTTPS sync cycle off the critical path: flush pending batches
    /// (POST — batchId dedupe), then pull rows (GET) and apply them exactly
    /// as the WS backfill would, fetching the checkpoint first when the
    /// state says the local doc lacks its frontier. Single-flight; failures
    /// retry on the next backoff cycle.
    fn spawn_offline_sync(&self) {
        use std::sync::atomic::Ordering::Relaxed;
        if crate::wake::is_resting() {
            return;
        }
        let Some(transport) = self.transport.clone() else {
            return;
        };
        if self.sync_busy.swap(true, Relaxed) {
            return;
        }
        let shared = self.shared.clone();
        let sink = self.sink.clone();
        let fetcher = self.fetcher.clone();
        let checkpoint_gate = self.checkpoint_gate.clone();
        let relay_client = self.relay.is_some();
        let events = self.events.clone();
        let busy = self.sync_busy.clone();
        let amnesty = self.cursor_amnesty_done.clone();
        let failed_dials = self.flags.failed_dials.load(Relaxed);
        let failing_for = {
            let mut since = lock(&self.flags.failing_since);
            if failed_dials == 0 {
                *since = None;
            } else {
                since.get_or_insert_with(tokio::time::Instant::now);
            }
            since.map_or(Duration::ZERO, |at| at.elapsed())
        };
        let dials_failing = self.relay.is_some()
            && failed_dials >= FALLBACK_AFTER_FAILED_DIALS
            && failing_for >= FALLBACK_AFTER_FAILING_FOR;
        let socketless = self.flags.socketless.load(Relaxed);
        // These belong in the room's queue, and a socket is the only way in. A
        // stored row here could depend on ops only peers hold, and it would park on
        // any old reader in the room. So the outbox holds them while a socket may
        // still answer: not once dials have kept failing for a few seconds. A send
        // then goes as a stored row, as it does without the layer, rather than wait
        // half a minute for this network to be called socketless.
        let hold_for_queue = !socketless
            && failing_for < QUEUE_HOLD_WHILE_DIALING
            && self.relay.as_ref().is_some_and(|relay| relay.queue_pushes());
        let flags = self.flags.clone();
        let group_key = self.group_key.clone();
        let room = self.room.clone();
        let room_context = crate::cipher::chat2_row_context(&room);
        let task = tokio::spawn(async move {
            // A queue parked on the relay's quota window replays nothing over
            // HTTP until that window passes: a full-queue replay is counted
            // against the same quota, and re-spending it keeps it closed.
            let quota_parked = {
                let sh = lock(&shared);
                sh.quota_blocked
                    && sh
                        .retry_at
                        .is_some_and(|at| at > tokio::time::Instant::now())
            };
            let batches: Vec<PendingPush> = if hold_for_queue || quota_parked {
                Vec::new()
            } else {
                lock(&shared).pending.iter().cloned().collect()
            };
            for push in batches {
                if !ensure_durable(&shared, sink.as_ref(), &push) {
                    break;
                }
                // The room stores what it is given: the payload leaves
                // sealed, or it leaves readable by the relay. Bound to this
                // chat like the socket path (`Actor::seal`).
                let Ok(bytes) =
                    crate::cipher::seal_with_context(group_key.as_deref(), &room_context, &push.bytes)
                else {
                    break;
                };
                match transport.push(push.batch_id, bytes).await {
                    Ok(ack) => {
                        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&ack) {
                            if let (Some(b), Some(seq)) = (v["batchId"].as_str(), v["seq"].as_u64())
                            {
                                let mut sh = lock(&shared);
                                if sink.acknowledge_update(b).is_ok() {
                                    sh.pending.retain(|p| p.batch_id != b);
                                    sh.quota_strikes = 0;
                                    if sh.pending.is_empty() {
                                        // This path drains the queue when no
                                        // socket can: it must also lift the
                                        // park, or every later HTTP replay
                                        // stays gated.
                                        sh.quota_blocked = false;
                                    }
                                }
                                // Contiguity rule (see handle_frame ACK): an
                                // own-push ack proves the server has rows up
                                // to `seq`, not that WE have the interleaved
                                // ones. The pull below starts at the honest
                                // cursor and walks the gap.
                                if seq <= sh.cursor + 1 {
                                    sh.cursor = sh.cursor.max(seq);
                                }
                                let cursor = sh.cursor;
                                drop(sh);
                                sink.advance_cursor(cursor);
                                let _ = events.send(ChatEvent::Applied);
                            }
                        }
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "chat2: http push failed; will retry");
                        break;
                    }
                }
            }
            let (cursor, replay_epoch, mut was_live, refresh_ticket, gap_generation) = {
                let mut sh = lock(&shared);
                let was_live = sh.http_live_epoch.take() == Some(sh.http_replay_epoch);
                (
                    sh.cursor,
                    sh.http_replay_epoch,
                    was_live,
                    sh.refresh_requested,
                    sh.row_gap_generation,
                )
            };
            let pull = if socketless {
                transport.fetch_rows_fallback(cursor)
            } else {
                transport.fetch_rows(cursor)
            };
            let body = match pull.await {
                Ok(body) => {
                    // HTTPS works while dials fail. The next pull says so.
                    if dials_failing && !flags.connected.load(Relaxed) {
                        flags.socketless.store(true, Relaxed);
                    }
                    body
                }
                Err(err) => {
                    tracing::warn!(error = %err, "chat2: http pull failed; will retry");
                    let mut sh = lock(&shared);
                    sh.http_replay_epoch = sh.http_replay_epoch.wrapping_add(1);
                    busy.store(false, Relaxed);
                    return;
                }
            };
            // u32-LE length-prefixed frames: state first, rows, rowsDone.
            let mut frames: Vec<wire::WireFrame> = Vec::new();
            let mut off = 0usize;
            while off + 4 <= body.len() {
                let len =
                    u32::from_le_bytes([body[off], body[off + 1], body[off + 2], body[off + 3]])
                        as usize;
                off += 4;
                if off + len > body.len() {
                    break;
                }
                if let Some(frame) = wire::decode(&body[off..off + len]) {
                    frames.push(frame);
                }
                off += len;
            }
            let mut iter = frames.into_iter();
            let Some(state_frame) = iter.next() else {
                busy.store(false, Relaxed);
                return;
            };
            if state_frame.kind == frame_type::STATE {
                if let Ok(state) =
                    serde_json::from_value::<wire::StateHeader>(state_frame.header.clone())
                {
                    lock(&shared).server = Some(state);
                    apply_cursor_amnesty(&shared, sink.as_ref(), &state, &amnesty);
                    let repaired_cursor = lock(&shared).cursor;
                    if repaired_cursor < cursor && cursor <= state.head_seq {
                        // This response was requested above the repaired
                        // frontier. Discard it and repull from the honest
                        // cursor rather than certifying an unfilled hole.
                        busy.store(false, Relaxed);
                        return;
                    }
                    let (repair_causal_history, repair_generation) = {
                        let shared = lock(&shared);
                        (shared.needs_checkpoint, shared.causal_gap_generation)
                    };
                    let contained = state.checkpoint_size == 0
                        || (!repair_causal_history && sink.contains_frontier(&state_frame.payload));
                    let deferred = !contained && !repair_causal_history && sink.relay_defer_checkpoint();
                    {
                        let mut sh = lock(&shared);
                        sh.checkpoint_deferred = deferred;
                        if deferred {
                            sh.room_frontier = state_frame.payload.to_vec();
                        }
                    }
                    let plan = plan_catch_up(cursor, &state, contained || deferred);
                    if repair_causal_history || cursor > state.head_seq {
                        was_live = false;
                    }
                    if cursor > state.head_seq {
                        sink.reset_cursor(0);
                    }
                    if let CatchUpPlan::CheckpointThenRows { .. } = plan {
                        was_live = false;
                        let fetched = tokio::time::timeout(
                            CHECKPOINT_FETCH_DEADLINE,
                            fetch_once(
                                checkpoint_gate,
                                fetcher.clone(),
                                sink.clone(),
                                state_frame.payload.to_vec(),
                                repair_causal_history,
                            ),
                        )
                        .await;
                        match fetched {
                            Ok(Ok((_gate, bytes))) => {
                                // The checkpoint arrives sealed; open it
                                // before the doc sees it. One this device
                                // cannot open is skipped, not fatal: the rows
                                // below carry the catch-up.
                                if let Some(bytes) = bytes {
                                    match open_checkpoint_payload(
                                        group_key.as_deref(),
                                        &room,
                                        state.checkpoint_seq,
                                        &bytes,
                                    ) {
                                        Ok(bytes) => {
                                            if sink.apply_checkpoint(&bytes, state.checkpoint_seq)
                                                .is_err()
                                            {
                                                busy.store(false, Relaxed);
                                                return;
                                            }
                                        }
                                        Err(_) => {
                                            tracing::error!(
                                                "chat2: a checkpoint arrived that this device cannot open; skipped"
                                            );
                                        }
                                    }
                                }
                                if relay_client {
                                    let mut sh = lock(&shared);
                                    sh.room_frontier = state_frame.payload.to_vec();
                                    sh.parked_checkpoint_tried = true;
                                }
                                let _ = events.send(ChatEvent::Applied);
                            }
                            _ => {
                                busy.store(false, Relaxed);
                                return;
                            }
                        }
                    }
                    let after = match plan {
                        CatchUpPlan::RowsOnly { after }
                        | CatchUpPlan::CheckpointThenRows { after } => after,
                    };
                    // A contained checkpoint covers the trimmed rows too;
                    // otherwise the first post-checkpoint row looks like a
                    // permanent sequence gap in the HTTPS fallback.
                    let mut sh = lock(&shared);
                    sh.cursor = if sh.cursor > state.head_seq {
                        after
                    } else {
                        sh.cursor.max(after)
                    };
                    if sh.causal_gap_generation == repair_generation {
                        sh.needs_checkpoint = false;
                    }
                }
            }
            let mut applied = false;
            for frame in iter {
                match frame.kind {
                    frame_type::ROW => {
                        let Ok(row) = serde_json::from_value::<wire::RowHeader>(frame.header)
                        else {
                            continue;
                        };
                        // Pulls request `after = cursor`, so rows arrive
                        // contiguous — but hold the rule anyway: a jump
                        // (trimmed log, server surprise) must not stamp the
                        // cursor over rows the doc never saw.
                        let replay = {
                            let sh = lock(&shared);
                            !was_live || sh.http_replay_epoch != replay_epoch || sh.needs_checkpoint
                        };
                        // Rows arrive sealed; open them before the doc sees
                        // them. A row this device cannot open is skipped
                        // (it will never open), not fatal: aborting the
                        // whole pull over one row left the room's content
                        // unread and the pull re-running on every tick.
                        let Ok(bytes) =
                            open_row_payload(group_key.as_deref(), &room, &frame.payload)
                        else {
                            note_unreadable_row(&shared, row.seq);
                            continue;
                        };
                        apply_remote_row(&shared, sink.as_ref(), &bytes, row.seq, replay);
                        applied = true;
                    }
                    frame_type::ROWS_DONE => {
                        if let Ok(done) =
                            serde_json::from_value::<wire::RowsDoneHeader>(frame.header)
                        {
                            let mut sh = lock(&shared);
                            if sh.http_replay_epoch == replay_epoch
                                && (sh.cursor >= done.head_seq || sh.relay_parked)
                                && !sh.needs_checkpoint
                            {
                                sh.http_live_epoch = Some(replay_epoch);
                                sh.caught_up = true;
                                if sh.row_gap_generation == gap_generation {
                                    sh.gap_repair = false;
                                }
                                if !sh.gap_repair {
                                    sh.refresh_completed = sh.refresh_completed.max(refresh_ticket);
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            if applied {
                let _ = events.send(ChatEvent::Applied);
            }
            busy.store(false, Relaxed);
        });
        *lock(&self.offline_task) = Some(task);
    }

    /// If a row/ack gap was flagged, request a backfill from the honest
    /// cursor. Bounded per session: a gap the server can't fill (should be
    /// impossible below the checkpoint floor) forces a redial, whose full
    /// catch-up is the stronger repair.
    async fn maybe_repair_gap(&self, pipe: &mut BinPipe, repairs: &mut u32) -> bool {
        const MAX_GAP_REPAIRS_PER_SESSION: u32 = 3;
        let (repair, truncated, no_progress, after) = {
            let mut shared = lock(&self.shared);
            if shared.needs_checkpoint {
                // A row backfill cannot restore dependencies already trimmed
                // into the checkpoint. Redial through the bounded backoff and
                // bypass frontier precision on the next catch-up.
                return false;
            }
            if shared.rows_req_outstanding {
                return true;
            }
            let repair = std::mem::take(&mut shared.gap_repair);
            let truncated = !repair && std::mem::take(&mut shared.rows_truncated);
            let no_progress = truncated && shared.cursor == shared.rows_truncated_at;
            (repair, truncated, no_progress, shared.cursor)
        };
        if no_progress {
            tracing::warn!(
                after,
                "chat2: a truncated page made no progress; redialing"
            );
            return false;
        }
        if !repair && !truncated {
            return true;
        }
        {
            let mut shared = lock(&self.shared);
            shared.replaying_gap = true;
            shared.rows_req_outstanding = true;
            if truncated {
                shared.rows_truncated_at = after;
            }
        }
        if repair {
            *repairs += 1;
            if *repairs > MAX_GAP_REPAIRS_PER_SESSION {
                tracing::warn!("chat2: gap repairs exhausted; redialing for a full catch-up");
                return false;
            }
        }
        if repair {
            tracing::info!(
                after,
                attempt = *repairs,
                "chat2: backfilling over a row gap"
            );
        } else {
            tracing::info!(after, "chat2: fetching the next truncated page");
        }
        let req = wire::encode(
            frame_type::ROWS_REQ,
            &wire::RowsReqHeader {
                after,
                exclude_own: false,
            },
            &[],
        );
        pipe.tx.send(req).await.is_ok()
    }

    async fn push_pending(&self, pipe: &mut BinPipe, in_flight: &mut HashSet<String>) -> bool {
        let batches: Vec<PendingPush> = {
            let shared = lock(&self.shared);
            // New edits must not retransmit every slow-to-ack batch. Keep
            // this set local to the session so a reconnect still replays
            // the durable outbox with exactly the same batch IDs.
            in_flight.retain(|id| shared.pending.iter().any(|p| &p.batch_id == id));
            if shared.quota_blocked {
                return true;
            } // push_head owns quota retries
            shared
                .pending
                .iter()
                .filter(|p| !in_flight.contains(&p.batch_id))
                .cloned()
                .collect()
        };
        for push in batches {
            if !ensure_durable(&self.shared, self.sink.as_ref(), &push) {
                return false;
            }
            let Ok(bytes) = self.seal(&push.bytes) else {
                return false;
            };
            let frame = wire::encode(
                self.push_kind(),
                &wire::PushHeader {
                    batch_id: &push.batch_id,
                },
                &bytes,
            );
            if pipe.tx.send(frame).await.is_err() {
                return false;
            }
            in_flight.insert(push.batch_id);
        }
        true
    }

    /// Apply one inbound protocol frame. False = protocol breakdown, redial.
    fn handle_frame(&self, frame: wire::WireFrame) -> bool {
        self.handle_frame_with_replay(frame, false)
    }

    fn handle_frame_with_replay(&self, frame: wire::WireFrame, replay: bool) -> bool {
        use std::sync::atomic::Ordering::Relaxed;
        if frame.kind == frame_type::RELAY {
            tracing::trace!(replay, "chat2 frame in: relay");
        } else {
            tracing::debug!(kind = frame.kind, replay, "chat2 frame in");
        }
        match frame.kind {
            frame_type::ROW => {
                let Ok(row) = serde_json::from_value::<wire::RowHeader>(frame.header) else {
                    return false;
                };
                // The room's rows are sealed: open them before they touch the
                // doc, and refuse a row that isn't sealed rather than
                // importing content the relay could read.
                let Ok(bytes) = self.open(&frame.payload) else {
                    // Unreadable, not fatal: skip it and keep the room.
                    self.skip_unreadable_row(row.seq);
                    return true;
                };
                // Own-device rows can still arrive (live relay of a racing
                // second socket, or a server that ignored excludeOwn) — Loro
                // re-import is a no-op; the cursor advance is what matters.
                // CONTIGUITY RULE: the cursor claims "every row ≤ cursor is
                // reflected in the doc", so it may only walk, never jump. A
                // gap means rows we never received (live broadcast mid-join)
                // — apply the bytes (loro parks dependents harmlessly), keep
                // the honest cursor, and ask for a backfill repair.
                let replay = replay || lock(&self.shared).replaying_gap;
                apply_remote_row(
                    &self.shared,
                    self.sink.as_ref(),
                    &bytes,
                    row.seq,
                    replay,
                );
                let _ = self.events.send(ChatEvent::Applied);
            }
            frame_type::ACK => {
                let Ok(ack) = serde_json::from_value::<wire::AckHeader>(frame.header) else {
                    return false;
                };
                let mut shared = lock(&self.shared);
                if self.sink.acknowledge_update(&ack.batch_id).is_ok() {
                    shared.pending.retain(|p| p.batch_id != ack.batch_id);
                    shared.quota_strikes = 0;
                } else {
                    shared.retry_at = Some(tokio::time::Instant::now() + QUOTA_RETRY);
                }
                // Same contiguity rule as ROW: our own batch landing at
                // `seq` proves rows up to seq exist server-side, not that we
                // HAVE the interleaved ones from other devices.
                if ack.seq > shared.cursor + 1 && shared.relay_parked {
                    // The cursor is holding on purpose; the re-read walks past this.
                } else if ack.seq > shared.cursor + 1 {
                    shared.gap_repair = true;
                    shared.row_gap_generation = shared.row_gap_generation.wrapping_add(1);
                    tracing::warn!(
                        seq = ack.seq,
                        cursor = shared.cursor,
                        "chat2: ack gap detected; holding cursor and requesting backfill"
                    );
                } else {
                    shared.cursor = shared.cursor.max(ack.seq);
                }
                let cursor = shared.cursor;
                // Quota drain: each grant immediately probes the next head
                // batch (one-per-grant, never a full-queue burst).
                if shared.quota_blocked {
                    if shared.pending.is_empty() {
                        shared.quota_blocked = false;
                    } else {
                        shared.retry_at = Some(tokio::time::Instant::now());
                    }
                }
                drop(shared);
                self.sink.advance_cursor(cursor);
                let _ = self.events.send(ChatEvent::Applied);
            }
            frame_type::QUEUED if self.relay.is_some() => {
                let Some(batch_id) = frame.header["batchId"].as_str() else {
                    return false;
                };
                // Held durably by the room. No row seq: the cursor doesn't move.
                let mut shared = lock(&self.shared);
                if self.sink.acknowledge_update(batch_id).is_ok() {
                    shared.pending.retain(|p| p.batch_id != batch_id);
                    shared.quota_strikes = 0;
                } else {
                    shared.retry_at = Some(tokio::time::Instant::now() + QUOTA_RETRY);
                }
                if shared.quota_blocked {
                    if shared.pending.is_empty() {
                        shared.quota_blocked = false;
                    } else {
                        shared.retry_at = Some(tokio::time::Instant::now());
                    }
                }
                drop(shared);
                let _ = self.events.send(ChatEvent::Applied);
            }
            kind if self.relay.is_some() && wire::is_relay_frame(kind) => {
                if let Some(relay) = &self.relay {
                    relay.room_frame(frame);
                }
            }
            frame_type::PRESENCE => {
                let _ = self.events.send(ChatEvent::Presence);
            }
            frame_type::ROWS_DONE => {
                let truncated = serde_json::from_value::<wire::RowsDoneHeader>(frame.header)
                    .is_ok_and(|done| done.truncated);
                let mut shared = lock(&self.shared);
                shared.replaying_gap = false;
                shared.rows_req_outstanding = false;
                if truncated {
                    shared.rows_truncated = true;
                }
            }
            frame_type::PROBE_OK => {
                if let Ok(probe) = serde_json::from_value::<wire::ProbeOkHeader>(frame.header) {
                    if let Some(server) = &mut lock(&self.shared).server {
                        server.head_seq = server.head_seq.max(probe.head_seq);
                    }
                }
            }
            frame_type::STATE => {
                // Late duplicate of a hello answer — refresh the server view.
                if let Ok(state) = serde_json::from_value::<wire::StateHeader>(frame.header) {
                    lock(&self.shared).server = Some(state);
                }
            }
            frame_type::ERROR => {
                self.flags.rejected.fetch_add(1, Relaxed);
                let code = frame.header["code"].as_str().unwrap_or("?").to_string();
                let message = frame.header["message"].as_str().unwrap_or("").to_string();
                let batch_id = frame.header["batchId"].as_str().unwrap_or("");
                // A repeat of a rejection already being worked through is
                // logged once: an extended quota park must not write a WARN
                // per probe.
                let mut repeated = false;
                match code.as_str() {
                    // Permanent verdicts on a specific batch: retire it, or
                    // it replays on every nudge/reconnect forever — the
                    // wedge class this design exists to kill. The ops stay
                    // in the local doc and travel with the next checkpoint.
                    "too_large" | "empty" | "bad_push" if !batch_id.is_empty() => {
                        if let Err(err) = self.sink.reject_update(batch_id) {
                            tracing::error!(%err, "chat2: cannot persist checkpoint obligation");
                            return false;
                        }
                        let mut shared = lock(&self.shared);
                        let before = shared.pending.len();
                        shared.pending.retain(|p| p.batch_id != batch_id);
                        let dropped = before != shared.pending.len();
                        drop(shared);
                        if dropped {
                            tracing::error!(
                                code,
                                batch_id,
                                "chat2: batch permanently rejected — retired \
                                 from the replay queue"
                            );
                            let _ = self.events.send(ChatEvent::PushRejected);
                        }
                    }
                    // Transient: the quota window passes on its own — keep
                    // the batch queued and head-probe on a doubling clock.
                    "quota" => {
                        let mut shared = lock(&self.shared);
                        repeated = shared.quota_blocked;
                        shared.quota_blocked = true;
                        shared.quota_strikes = shared.quota_strikes.saturating_add(1);
                        // Rejected pushes count against the window too, so a
                        // fixed clock can keep the window closed: back off
                        // toward it, then keep probing once a window.
                        let shift = shared.quota_strikes.saturating_sub(1).min(4);
                        let wait = QUOTA_RETRY
                            .checked_mul(1 << shift)
                            .unwrap_or(QUOTA_WINDOW)
                            .min(QUOTA_WINDOW);
                        shared.retry_at = Some(tokio::time::Instant::now() + wait);
                        tracing::debug!(strikes = shared.quota_strikes, ?wait,
                            "chat2: quota; backing off the head probe");
                    }
                    _ => {}
                }
                if repeated {
                    tracing::debug!(code, message, "chat2: server rejected a frame");
                } else {
                    tracing::warn!(code, message, "chat2: server rejected a frame");
                }
            }
            other => {
                // Unknown server frame: tolerate (future protocol additions).
                tracing::debug!(kind = other, "chat2: ignoring unknown frame type");
            }
        }
        true
    }
}

/// Download the room's checkpoint unless whoever held the gate just brought it in.
/// The returned guard is held until the caller has imported the bytes. A causal
/// repair reads regardless: it's looking for what its doc claims to contain.
async fn fetch_once(
    gate: Arc<tokio::sync::Mutex<()>>,
    fetcher: Arc<dyn CheckpointFetcher>,
    sink: Arc<dyn ChatDocSink>,
    frontier: Vec<u8>,
    repair: bool,
) -> Result<(tokio::sync::OwnedMutexGuard<()>, Option<Vec<u8>>), SyncError> {
    let held = gate.lock_owned().await;
    if !repair && sink.contains_frontier(&frontier) {
        return Ok((held, None));
    }
    let bytes = fetcher.fetch().await?;
    Ok((held, Some(bytes)))
}

/// Always true, so it can sit in a send's condition.
fn log_relay_out(frame: &[u8], stage: &str) -> bool {
    let kind = frame.first().copied().unwrap_or(0);
    if kind == frame_type::RELAY {
        tracing::trace!(stage, "chat2 frame out: relay");
    } else {
        tracing::debug!(kind, stage, "chat2 frame out");
    }
    true
}

async fn recv_relay(rx: &mut Option<mpsc::Receiver<Vec<u8>>>) -> Option<Vec<u8>> {
    match rx {
        Some(rx) => rx.recv().await,
        None => std::future::pending().await,
    }
}

async fn recv_relay_event(
    rx: &mut Option<broadcast::Receiver<crate::chat_relay::RelayEvent>>,
) -> Result<crate::chat_relay::RelayEvent, broadcast::error::RecvError> {
    match rx {
        Some(rx) => rx.recv().await,
        None => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests;
