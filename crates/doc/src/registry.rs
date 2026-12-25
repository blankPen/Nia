//! Workspace registry — the client side of the row-table sidebar sync that
//! replaces the Loro workspace doc (docs/registry-sync.md).
//!
//! [`RegistryDoc`] is a local replica of the per-user registry room:
//! - `authoritative` rows — the server's truth, replaced wholesale by `state`/
//!   `rows` frames (the server merges; clients never re-merge server rows);
//! - `pending` op batches — local writes not yet acked, replayed over the
//!   authoritative rows for every read (optimistic overlay), re-pushed on
//!   reconnect (idempotent by strict-`>` clock compare). Repeated writes to
//!   one row in the unsent tail coalesce ([`coalesce_ops`]) wherever the
//!   room's outcome — rows AND push notifications — stays identical, so an
//!   offline queue grows with rows touched and status transitions, not with
//!   writes made (see `RegistryDoc::coalesce_unsent`);
//! - an HLC clock stamping every local write.
//!
//! A local-only replica ([`RegistryDoc::set_local_only`]) has no server to
//! ack anything: its writes fold straight into `authoritative` and `pending`
//! stays empty.
//!
//! The merge function [`apply_op`] mirrors `relay/src/registry-core.ts` 1:1 —
//! the shared test vectors live in both files; change them together. The
//! typed API mirrors the old `WorkspaceDoc` surface so `WorkspaceHost` is a
//! drop-in swap.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use nia_proto::{Chat, ChatConfig, Device, MAX_SIDEBAR_PINS, Session, SidebarPreferences, Space};

use crate::schema::DocError;
use crate::workspace::{DeletedSpace, WorkspaceState};

/// Row kinds — synced sidebar entities plus user preferences.
pub const KIND_DEVICES: &str = "devices";
pub const KIND_SPACES: &str = "spaces";
pub const KIND_CHATS: &str = "chats";
pub const KIND_SESSIONS: &str = "sessions";
pub const KIND_PREFERENCES: &str = "preferences";

/// Readiness only; membership and order live on individual pins.
pub const SIDEBAR_PINS_STATE_ID: &str = "sidebarPins";
pub const KIND_SIDEBAR_PINS: &str = "sidebarPins";
/// A repository's name and icon, shared by its copies; see `repository_looks`.
pub const KIND_REPOSITORY_LOOKS: &str = "repositoryLooks";
mod bots;
pub use bots::{KIND_BOTS, SyncedBot};
mod cloud_agents;
pub use cloud_agents::{CloudAgentChoice, CloudAgentChoices, KIND_CLOUD_AGENTS};
mod repository_looks;
mod row_cache;
mod sidebar_pins;
mod sidebar_sections;

/// Snapshot row id in the local `DocsStore` for the persisted registry state.
pub const REGISTRY_DOC_ID: &str = "registry1";

// ── field sealing ───────────────────────────────────────────────────────────
//
// The registry is shared through the relay, which merges and stores every
// field. A chat's title, its last-message preview, and the workspace paths
// are user content, so a paired replica keeps those values sealed and the
// typed reads open them: the plaintext never leaves this device. Values that
// carry no marker (written by an unpaired build, or before this existed) pass
// through untouched, so old and new rows coexist.

/// Marker that a field value was sealed by [`FieldCodec::seal`].
///
/// `nseal1:` carries the text of a string field, with nothing saying that it
/// is text: a value that was not a string could not be sealed at all, and a
/// string that happened to read as JSON could not be told apart from one.
pub const SEALED_FIELD_PREFIX: &str = "nseal1:";

/// Marker for a sealed value whose payload is JSON.
///
/// Every value — a string, an object, an array, a null — is written as JSON
/// behind this marker, so the reader recovers exactly what was sealed. The
/// older `nseal1:` envelopes stay readable: they hold text, and they open as
/// text.
pub const SEALED_FIELD_PREFIX_V2: &str = "nseal2:";

/// Encrypts the registry fields that must not reach the relay.
///
/// Implemented where the group key lives (the sync layer); `nia-doc` itself
/// holds no key. `seal` returns the value to store — the input unchanged when
/// there is no group to protect (an unpaired device), and `null` when the
/// device is in a group but cannot open its key yet (never the plaintext), so
/// a write is not lost to an unreadable envelope but is also never published
/// in the clear.
pub trait FieldCodec: Send + Sync {
    fn seal(&self, field: &str, value: &Value) -> Value;
    /// Decrypt a stored value; anything this codec didn't seal is returned as
    /// it is.
    fn open(&self, field: &str, value: &Value) -> Value;
    /// Whether this codec can put a private field on the wire right now.
    ///
    /// A device that is in a group but holds no key yet cannot seal user
    /// content. It must not send it in the clear — and it must not send it
    /// as `null` either: a null is a write, and it would overwrite the good
    /// value another device wrote, with a newer clock. Such a write waits
    /// for the key (see [`RegistryDoc::held_len`]).
    fn can_seal(&self) -> bool {
        true
    }
}

/// No key: every field travels as it is (an unpaired device, dev mode).
#[derive(Debug, Default, Clone, Copy)]
pub struct PlainFields;

impl FieldCodec for PlainFields {
    fn seal(&self, _field: &str, value: &Value) -> Value {
        value.clone()
    }
    fn open(&self, _field: &str, value: &Value) -> Value {
        value.clone()
    }
}

/// Whether a field of a kind is user content rather than routing metadata.
///
/// Ids, clocks, flags, timestamps and the owning device stay readable: the
/// relay and the other devices route on them (and the reply/ack protocol
/// compares them). Everything listed here is what a person typed or a path
/// they work in.
pub fn private_field(kind: &str, field: &str) -> bool {
    match kind {
        KIND_CHATS => matches!(
            field,
            "title"
                | "cwd"
                | "branch"
                | "lastMessagePreview"
                | "harnessSessionId"
                | "harnessSessionCwd"
                // The repository this chat ran in: an absolute path, a branch
                // and a commit — where the person works, not what the relay
                // needs to route the row.
                | "sourceContext"
                | "checkoutId"
                // The chat's own settings: the model, its options, the
                // sandbox level. Options are free-form, so they can hold
                // anything the person typed.
                | "config"
        ),
        KIND_SPACES => matches!(field, "path" | "name" | "githubRepo"),
        // A running session's background work: the command line that was
        // run (which can carry a token or a path) and the agent's one-line
        // description of it.
        KIND_SESSIONS => matches!(field, "backgroundTasks" | "waiting"),
        // A Bot's identity is user content too: its name, its soul summary,
        // the projects (with their notes) and the avatar picture.
        KIND_BOTS => matches!(field, "name" | "soulSummary" | "projects" | "avatar"),
        _ => false,
    }
}

/// One private field's plaintext, as this device holds it, and the clock of
/// the write it belongs to.
///
/// The plaintext is the LOCAL copy of a value the relay only ever sees
/// sealed. The clock is what says "this plaintext IS that value": a field
/// written again (a newer clock) invalidates the old plaintext, so a stale
/// one is never served in place of a newer value.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlainField {
    /// The value as it reads — the plaintext behind the sealed copy.
    pub value: Value,
    /// The per-field clock of the row this plaintext belongs to.
    pub clock: String,
}

/// The plaintext mirror: kind → id → field → plaintext.
///
/// It exists so that reading a chat's title, path or preview on THIS device
/// never depends on the group key. The registry's rows hold the sealed
/// copies (the relay's bytes, which the room's content digest is computed
/// over); the mirror holds the plaintext this device read out of them, and
/// keeps it across a key change — the whole point: a key that is replaced,
/// lost, or held by a device this one does not know about must not take the
/// local history with it.
pub type PlainMirror = BTreeMap<String, BTreeMap<String, BTreeMap<String, PlainField>>>;

/// The plaintext mirror, and what a save still owes it.
///
/// A save carries the mirror of the rows it carries — and of the rows whose
/// plaintext changed since the last save (a read that opens a sealed value
/// mirrors it without changing the row itself). `versions` says which rows
/// those are, `captured` remembers what the pending save carried, so an
/// acknowledged save clears exactly those — and only those.
#[derive(Default)]
struct PlainState {
    map: PlainMirror,
    /// When each row's mirrored copy last changed.
    versions: std::collections::HashMap<(String, String), u64>,
    /// Bumped on every change.
    counter: u64,
    /// What the pending save carried: row → the version it carried.
    captured: std::collections::HashMap<(String, String), u64>,
}

/// Whether `opened` is a value the codec really opened: it differs from the
/// stored bytes, and it is not "nothing".
///
/// The check is semantic on purpose. The seal format is the codec's
/// business (an envelope prefix today, a marker in the tests), and a codec
/// that cannot open a value answers with `null` — which must never be taken
/// for the plaintext it stands for.
fn really_opened(stored: &Value, opened: &Value) -> bool {
    !opened.is_null() && opened != stored
}

/// Whether a value is already a sealed envelope.
///
/// A value that is sealed travels as it is: sealing it again would bury the
/// envelope inside a second one, and the reader would open the outer layer
/// and find the inner envelope instead of the content.
fn is_sealed_value(value: &Value) -> bool {
    value.as_str().is_some_and(|text| {
        text.starts_with(SEALED_FIELD_PREFIX_V2) || text.starts_with(SEALED_FIELD_PREFIX)
    })
}

/// The same op, carrying only some of its fields (and only their clocks).
///
/// Splitting an op in two keeps the write's causality: both halves carry
/// the same clock, and each field keeps the clock it was written with.
fn op_with_fields(op: &RowOp, fields: BTreeMap<String, Value>) -> RowOp {
    let mut out = op.clone();
    out.clocks = op.clocks.as_ref().map(|clocks| {
        clocks
            .iter()
            .filter(|(field, _)| fields.contains_key(*field))
            .map(|(field, clock)| (field.clone(), clock.clone()))
            .collect()
    });
    out.set = Some(fields);
    out
}

/// Replace a row's sealed private fields with their plaintext, when `codec`
/// can open them.
fn open_row_private_with(codec: &dyn FieldCodec, row: &mut RegistryRow) {
    let kind = row.kind.clone();
    for (field, value) in row.fields.iter_mut() {
        if !private_field(&kind, field) {
            continue;
        }
        let opened = codec.open(field, value);
        if really_opened(value, &opened) {
            *value = opened;
        }
    }
}

// ── HLC ─────────────────────────────────────────────────────────────────────

/// Encode an HLC string: `{ms:013}-{counter:06}-{device}`. Fixed-width zero
/// padding makes lexicographic order = (ms, counter, device) order, and the
/// device suffix makes the order total (two writers can never tie).
pub fn encode_hlc(ms: i64, counter: u32, device: &str) -> String {
    format!("{ms:013}-{counter:06}-{device}")
}

/// `a` strictly newer than `b` (`None` = never written, loses to any).
fn hlc_newer(a: &str, b: Option<&str>) -> bool {
    match b {
        None => true,
        Some(b) => a > b,
    }
}

/// Monotonic HLC source: never emits the same or an earlier clock twice, even
/// across a wall-clock regression or restart (state persists with the doc).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HlcClock {
    last_ms: i64,
    counter: u32,
}

impl HlcClock {
    fn next(&mut self, now_ms: i64, device: &str) -> String {
        if now_ms > self.last_ms {
            self.last_ms = now_ms;
            self.counter = 0;
        } else {
            self.counter += 1;
            if self.counter > 999_999 {
                self.last_ms += 1;
                self.counter = 0;
            }
        }
        encode_hlc(self.last_ms, self.counter, device)
    }
}

// ── rows and ops (wire-compatible with relay/src/registry-core.ts) ───────────

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegistryRow {
    pub kind: String,
    pub id: String,
    /// Server seq of the batch that last touched this row (0 locally).
    #[serde(default)]
    pub seq: u64,
    #[serde(default)]
    pub deleted: bool,
    /// Tombstone clock — an upsert newer than this revives the row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub del_hlc: Option<String>,
    #[serde(default)]
    pub fields: BTreeMap<String, Value>,
    /// Per-field last-write clocks.
    #[serde(default)]
    pub clocks: BTreeMap<String, String>,
}

impl RegistryRow {
    fn tombstone(kind: &str, id: &str, hlc: String) -> Self {
        Self {
            kind: kind.to_string(),
            id: id.to_string(),
            seq: 0,
            deleted: true,
            del_hlc: Some(hlc),
            fields: BTreeMap::new(),
            clocks: BTreeMap::new(),
        }
    }

    /// The newest clock anywhere on the row (delete-vs-live comparison base).
    fn max_clock(&self) -> Option<&str> {
        let mut max = self.del_hlc.as_deref();
        for clock in self.clocks.values() {
            if max.is_none_or(|m| clock.as_str() > m) {
                max = Some(clock);
            }
        }
        max
    }
}

// ── content digest (registry rooms, for cheap divergence detection) ──────────

/// FNV-1a over a canonical, length-prefixed encoding of the whole row table.
///
/// Mirrors `digestRows` in `relay/src/registry-core.ts` byte for byte. The
/// digest deliberately excludes `seq`: it names the batch that last touched a
/// row, not the row's content, and a locally folded write keeps its old seq.
/// Two replicas that hold the same rows must produce the same value or one of
/// them missed an update the cursor claimed to cover.
pub fn digest_rows<'a>(rows: impl IntoIterator<Item = &'a RegistryRow>) -> u64 {
    digest_rows_with(rows, false)
}

/// The digest the relay and a client agree on WITHOUT the private field
/// values.
///
/// A client now keeps user content in plaintext on its own disk (it seals
/// only what it pushes), while the relay stores the sealed envelope it was
/// sent. Hashing the values would therefore always disagree. Hashing the
/// field NAMES and CLOCKS still catches the divergence the digest exists
/// for — which rows this replica has, and which write won each field — and
/// both sides can compute it: the relay knows a private field's clock and
/// name, the client knows its plaintext's clock and name. The relay sends
/// this as `digestV2`; a client that has one compares against it, and a
/// relay that does not (an older build) skips the comparison.
pub fn digest_rows_public<'a>(rows: impl IntoIterator<Item = &'a RegistryRow>) -> u64 {
    digest_rows_with(rows, true)
}

fn digest_rows_with<'a>(
    rows: impl IntoIterator<Item = &'a RegistryRow>,
    skip_private_values: bool,
) -> u64 {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;

    fn feed(hash: &mut u64, bytes: &[u8]) {
        for byte in bytes {
            *hash ^= u64::from(*byte);
            *hash = hash.wrapping_mul(PRIME);
        }
    }

    fn feed_u64(hash: &mut u64, value: u64) {
        feed(hash, &value.to_le_bytes());
    }

    fn feed_str(hash: &mut u64, value: &str) {
        feed_u64(hash, value.len() as u64);
        feed(hash, value.as_bytes());
    }

    fn feed_value(hash: &mut u64, value: &Value) {
        match value {
            Value::Null => feed(hash, b"n"),
            Value::Bool(true) => feed(hash, b"b1"),
            Value::Bool(false) => feed(hash, b"b0"),
            Value::Number(number) => {
                feed(hash, b"d");
                let text = if let Some(int) = number.as_i64() {
                    int.to_string()
                } else if let Some(uint) = number.as_u64() {
                    uint.to_string()
                } else {
                    number.as_f64().map(|f| f.to_string()).unwrap_or_default()
                };
                feed_str(hash, &text);
            }
            Value::String(text) => {
                feed(hash, b"s");
                feed_str(hash, text);
            }
            Value::Array(items) => {
                feed(hash, b"a");
                feed_u64(hash, items.len() as u64);
                for item in items {
                    feed_value(hash, item);
                }
            }
            Value::Object(map) => {
                feed(hash, b"o");
                feed_u64(hash, map.len() as u64);
                for (key, item) in map {
                    feed_str(hash, key);
                    feed_value(hash, item);
                }
            }
        }
    }

    let mut sorted: Vec<&RegistryRow> = rows.into_iter().collect();
    sorted.sort_by(|a, b| (&a.kind, &a.id).cmp(&(&b.kind, &b.id)));
    let mut hash = OFFSET;
    for row in sorted {
        feed(&mut hash, b"r");
        feed_str(&mut hash, &row.kind);
        feed_str(&mut hash, &row.id);
        feed(&mut hash, if row.deleted { b"1" } else { b"0" });
        feed_str(&mut hash, row.del_hlc.as_deref().unwrap_or(""));
        feed_u64(&mut hash, row.fields.len() as u64);
        for (key, value) in &row.fields {
            feed_str(&mut hash, key);
            // A private field contributes its name and (below) its clock,
            // never its value: locally it is plaintext, on the relay it is a
            // sealed envelope, and the two must still hash the same.
            if skip_private_values && private_field(&row.kind, key) {
                feed(&mut hash, b"p");
            } else {
                feed_value(&mut hash, value);
            }
        }
        feed_u64(&mut hash, row.clocks.len() as u64);
        for (key, clock) in &row.clocks {
            feed_str(&mut hash, key);
            feed_str(&mut hash, clock);
        }
    }
    hash
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OpKind {
    /// Creates, and revives tombstones when newer.
    Upsert,
    /// Never creates or revives ("never invent rows").
    Update,
    /// Tombstones when causally newer than the row.
    Delete,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RowOp {
    pub kind: String,
    pub id: String,
    pub op: OpKind,
    /// Field writes; `Value::Null` deletes the field (still a clocked write).
    /// Absent for deletes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub set: Option<BTreeMap<String, Value>>,
    /// Clock for every write in `set` without an entry in `clocks`.
    pub hlc: String,
    /// Per-field clock overrides — re-seed pushes carry a row's ORIGINAL
    /// clocks so recovery never coarsens causality.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clocks: Option<BTreeMap<String, String>>,
}

impl RowOp {
    fn clock_for<'a>(&'a self, field: &str) -> &'a str {
        self.clocks
            .as_ref()
            .and_then(|c| c.get(field))
            .map_or(self.hlc.as_str(), String::as_str)
    }
}

/// The device a row belongs to. `deviceId` is not sealed — the relay routes
/// rows by it — so it survives a tombstone and says who may claim the row
/// back.
pub fn owner_of(row: &RegistryRow) -> Option<&str> {
    match row.fields.get("deviceId") {
        Some(Value::String(owner)) if !owner.is_empty() => Some(owner.as_str()),
        _ => None,
    }
}

/// Apply one op to a row — the 1:1 mirror of `applyOp` in
/// `relay/src/registry-core.ts`. Returns the new row (`None` only for an
/// `update` on a missing row) and whether anything changed.
///
/// The pusher is not named: nobody claims a row here. A row that was
/// tombstoned comes back only from a write that is causally newer than the
/// tombstone — which is what a peer replaying a frame does.
pub fn apply_op(row: Option<&RegistryRow>, op: &RowOp) -> (Option<RegistryRow>, bool) {
    apply_op_by(row, op, None)
}

/// [`apply_op`] with the device that pushed the op.
///
/// `by` is the device that pushed the op: a row the device owns can be taken
/// back from a tombstone, whatever clock it pushes with — a device that was
/// removed from the group takes its own rows with it when it joins again, and
/// nobody else can.
pub fn apply_op_by(
    row: Option<&RegistryRow>,
    op: &RowOp,
    by: Option<&str>,
) -> (Option<RegistryRow>, bool) {
    if op.op == OpKind::Delete {
        return match row {
            // Tombstone-on-missing guards against a late create racing the delete.
            None => (
                Some(RegistryRow::tombstone(&op.kind, &op.id, op.hlc.clone())),
                true,
            ),
            Some(row) => {
                let beats = if row.deleted {
                    hlc_newer(&op.hlc, row.del_hlc.as_deref())
                } else {
                    hlc_newer(&op.hlc, row.max_clock())
                };
                if beats {
                    let mut gone = row.clone();
                    gone.deleted = true;
                    gone.del_hlc = Some(op.hlc.clone());
                    // The owner is routing information, not content: it stays,
                    // so the tombstone still says whose row this was.
                    let owner = owner_of(row).map(str::to_string);
                    gone.fields.clear();
                    gone.clocks.clear();
                    if let Some(owner) = owner {
                        gone.fields.insert("deviceId".to_string(), Value::String(owner));
                    }
                    (Some(gone), true)
                } else {
                    (Some(row.clone()), false)
                }
            }
        };
    }

    let mut base = match row {
        None => {
            if op.op == OpKind::Update {
                return (None, false);
            }
            RegistryRow {
                kind: op.kind.clone(),
                id: op.id.clone(),
                seq: 0,
                deleted: false,
                del_hlc: None,
                fields: BTreeMap::new(),
                clocks: BTreeMap::new(),
            }
        }
        Some(row) if row.deleted => {
            if op.op == OpKind::Update {
                return (Some(row.clone()), false);
            }
            // A tombstone is lifted by a newer write — or by the device the
            // row belonged to, pushing it again.
            let owner = owner_of(row).map(str::to_string);
            let claims = match (by, owner.as_deref()) {
                (Some(by), Some(owner)) => by == owner,
                _ => false,
            };
            if !claims && !hlc_newer(&op.hlc, row.del_hlc.as_deref()) {
                return (Some(row.clone()), false);
            }
            // Revival: the tombstone loses wholesale; the upsert's fields are
            // the row.
            let mut fields = BTreeMap::new();
            if let Some(owner) = owner {
                fields.insert("deviceId".to_string(), Value::String(owner));
            }
            RegistryRow {
                kind: row.kind.clone(),
                id: row.id.clone(),
                seq: row.seq,
                deleted: false,
                del_hlc: row.del_hlc.clone(),
                fields,
                clocks: BTreeMap::new(),
            }
        }
        Some(row) => row.clone(),
    };

    let mut changed = row.is_none() || (row.is_some_and(|r| r.deleted) && !base.deleted);
    if let Some(set) = &op.set {
        for (key, value) in set {
            let clock = op.clock_for(key);
            if !hlc_newer(clock, base.clocks.get(key).map(String::as_str)) {
                continue;
            }
            if value.is_null() {
                base.fields.remove(key);
            } else {
                base.fields.insert(key.clone(), value.clone());
            }
            base.clocks.insert(key.clone(), clock.to_string());
            changed = true;
        }
    }
    if changed {
        base.deleted = false;
        (Some(base), true)
    } else {
        (Some(base), false)
    }
}

/// A row as a re-seed op (server-behind-client recovery): one upsert carrying
/// the row's ORIGINAL per-field clocks, or a delete for tombstones.
pub fn row_to_seed_op(row: &RegistryRow) -> RowOp {
    if row.deleted {
        return RowOp {
            kind: row.kind.clone(),
            id: row.id.clone(),
            op: OpKind::Delete,
            set: None,
            hlc: row
                .del_hlc
                .clone()
                .unwrap_or_else(|| encode_hlc(0, 0, "seed")),
            clocks: None,
        };
    }
    RowOp {
        kind: row.kind.clone(),
        id: row.id.clone(),
        op: OpKind::Upsert,
        set: Some(
            row.fields
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        ),
        hlc: row
            .max_clock()
            .map(str::to_string)
            .unwrap_or_else(|| encode_hlc(0, 0, "seed")),
        clocks: Some(row.clocks.clone()),
    }
}

/// One op with EXACTLY the effect of applying `a` then `b` (same row) to any
/// row state — live, tombstoned, or missing — or `None` when no single op
/// can express the pair. Per-field writes always merge (newest clock wins, a
/// tie keeps `a`, as in [`apply_op`]); what can break exactness is
/// existence: an update never creates/revives, and an upsert revives a
/// tombstone on its own `hlc` with ALL its fields. So:
/// - `b` update: `a` alone decides existence → `a`'s kind and revival clock;
/// - `b` upsert: exact when `a` (an upsert) can never revive where `b` would
///   not (`b.hlc <= a.hlc`), or when `b` overwrites every field `a` wrote
///   with a newer clock — whatever `a` revived or created, `b` replaces;
/// - deletes compare against the row's clocks at apply time and never fold.
///
/// The steady-state writers (full-row session/chat/device upserts, field
/// updates) all hit the exact cases. A merge whose result the room would
/// reject as oversized ([`MAX_OP_BYTES`]) is refused too: the inputs stay
/// separate and each still fits.
pub fn coalesce_ops(a: &RowOp, b: &RowOp) -> Option<RowOp> {
    if a.kind != b.kind || a.id != b.id {
        return None;
    }
    let (op, hlc) = match (a.op, b.op) {
        (OpKind::Delete, _) | (_, OpKind::Delete) => return None,
        (_, OpKind::Update) => (a.op, a.hlc.clone()),
        (OpKind::Upsert, OpKind::Upsert) if b.hlc <= a.hlc || shadows(b, a) => {
            (OpKind::Upsert, a.hlc.clone().max(b.hlc.clone()))
        }
        (OpKind::Update, OpKind::Upsert) if shadows(b, a) => (OpKind::Upsert, b.hlc.clone()),
        _ => return None,
    };
    let mut writes: BTreeMap<String, (Value, String)> = BTreeMap::new();
    for (key, value) in a.set.iter().flatten() {
        writes.insert(key.clone(), (value.clone(), a.clock_for(key).to_string()));
    }
    for (key, value) in b.set.iter().flatten() {
        let clock = b.clock_for(key);
        if writes
            .get(key)
            .is_none_or(|(_, prev)| hlc_newer(clock, Some(prev)))
        {
            writes.insert(key.clone(), (value.clone(), clock.to_string()));
        }
    }
    // Every write keeps its ORIGINAL clock; only those differing from the
    // op's `hlc` need an explicit override.
    let mut set = BTreeMap::new();
    let mut clocks = BTreeMap::new();
    for (key, (value, clock)) in writes {
        if clock != hlc {
            clocks.insert(key.clone(), clock);
        }
        set.insert(key, value);
    }
    let merged = RowOp {
        kind: a.kind.clone(),
        id: a.id.clone(),
        op,
        set: Some(set),
        hlc,
        clocks: (!clocks.is_empty()).then_some(clocks),
    };
    fits_op_budget(&merged).then_some(merged)
}

/// Per-op serialized budget — the 1:1 mirror of `MAX_OP_BYTES` in
/// `relay/src/registry-core.ts`; `validateOp` rejects (and with it the whole
/// batch) any op whose `JSON.stringify` is longer.
pub const MAX_OP_BYTES: usize = 16 * 1024;

/// Per-batch serialized budget.
///
/// The push route reads the body into memory under a byte cap, so a batch
/// has to fit in it — the op cap alone does not guarantee that (400 ops of
/// chat and session rows are ~96 KB). Kept under the relay's own cap with
/// room for the batch envelope (`{"batch":…,"ops":[…]}`) and the separators
/// between the ops.
///
/// The budget covers the **whole body**, not the ops alone: the body is
/// `{"batch":"…","ops":[…]}`, and the commas and the brackets between the
/// ops are part of it. Counting only the ops left the body over the relay's
/// cap by exactly that much — a batch of 50 chat rows is 63 KB of ops and
/// 63.7 KB as a body, and the relay (which reads the body under a 64 KB
/// cap) dropped the connection instead of answering, so the client retried
/// the same oversized batch for ever and the queue never moved.
pub const MAX_BATCH_BYTES: usize = 48 * 1024;

/// The envelope around the ops: `{"batch":"…","ops":[]}` plus the commas
/// between the ops. Every op costs one comma, and the envelope itself a
/// fixed few dozen bytes.
const BATCH_ENVELOPE_BYTES: usize = 64;

/// How many bytes `op` takes once serialized.
///
/// A `RowOp` always serializes (it is plain data), so this never fails; if
/// it somehow did, the op's own cap is the honest upper bound.
fn op_bytes(op: &RowOp) -> usize {
    serde_json::to_vec(op)
        .map(|bytes| bytes.len())
        .unwrap_or(MAX_OP_BYTES)
}

/// Whether `op` passes the room's size check. serde_json's UTF-8 byte count
/// is never below `JSON.stringify`'s UTF-16 length for the same value, so
/// this errs toward "too large".
fn fits_op_budget(op: &RowOp) -> bool {
    serde_json::to_vec(op).is_ok_and(|bytes| bytes.len() <= MAX_OP_BYTES)
}

/// The `sessions` fields the room's push notifications switch on
/// (`notificationFor` in the retired edge's `push-notify.ts`): the status indicator
/// and the completed-turn marker. `updatedAt` only gates staleness, so the
/// 10 s keepalive touch differs from its predecessor only there.
fn session_signal(op: &RowOp) -> (Option<&Value>, Option<&Value>) {
    let field = |name: &str| op.set.as_ref().and_then(|s| s.get(name));
    (field("status"), field("lastCompletedTurn"))
}

/// A `chats` op that can change what a session notification sees
/// (`chatForNotification`: existence/deletion, side-chat origin, archived,
/// title). Freshness writes (`lastMessage*`, `lastSeenAt`, …) cannot.
fn chat_gates_notifications(op: &RowOp) -> bool {
    op.op != OpKind::Update
        || op.set.as_ref().is_some_and(|s| {
            ["title", "archived", "parentChatId"]
                .iter()
                .any(|k| s.contains_key(*k))
        })
}

/// `b` writes every field `a` writes, each with a strictly newer clock.
fn shadows(b: &RowOp, a: &RowOp) -> bool {
    let b_set = b.set.as_ref();
    a.set.iter().flatten().all(|(key, _)| {
        b_set.is_some_and(|s| s.contains_key(key))
            && hlc_newer(b.clock_for(key), Some(a.clock_for(key)))
    })
}

// ── pending batches ─────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingBatch {
    pub batch: String,
    pub ops: Vec<RowOp>,
    /// True while the batch is in flight on the CURRENT connection (cleared
    /// on disconnect so reconnects re-push). Not persisted meaningfully — a
    /// restart implies a fresh connection.
    #[serde(default, skip_serializing)]
    pub in_flight: bool,
}

// ── the doc ─────────────────────────────────────────────────────────────────

/// What [`RegistryDoc::apply_state`] decided about a `state` frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StateOutcome {
    /// Delta applied over existing authoritative rows.
    Delta,
    /// Full state replaced local authoritative rows.
    Replaced,
    /// The server is BEHIND this client (wiped/reset storage): local rows were
    /// kept and a re-seed batch was enqueued. The caller must push pending.
    Reseeded,
}

/// Bump to force every client ONE full resync on its next boot (persisted
/// snapshots below this epoch zero their cursor on load). 1 = the
/// cursor-jump healing (ack/gap fixes below). 2 = rooms that lost rows under
/// an intact seq: a full hello/re-pull is the only way a replica notices its
/// local-only rows and re-seeds them (field incident: restored chats that
/// could not be archived because the room never had their rows).
const CURRENT_RESYNC_EPOCH: u32 = 2;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedState {
    v: u32,
    /// Cursor-integrity epoch: bumping [`CURRENT_RESYNC_EPOCH`] forces every
    /// client one full resync on its first load after upgrading (heals
    /// snapshots whose cursor jumped past unapplied rows). Additive —
    /// pre-epoch snapshots default to 0.
    #[serde(default)]
    resync_epoch: u32,
    device_id: String,
    server_seq: u64,
    gc_floor: u64,
    clock: HlcClock,
    /// See [`RegistryDoc::local_writes`]. Additive — older snapshots default
    /// to `false`.
    #[serde(default)]
    local_writes: bool,
    rows: Vec<RegistryRow>,
    pending: Vec<PendingBatch>,
    /// The writes waiting for the group key (see [`RegistryDoc::held`]).
    /// Additive — older snapshots default to empty.
    #[serde(default)]
    held: Vec<RowOp>,
    /// The plaintext mirror (see [`RegistryDoc::plain`]). Additive — older
    /// snapshots default to empty, and the mirror refills from the rows.
    #[serde(default)]
    plain: PlainMirror,
}

/// What a save of the changes since the previous one holds (see
/// [`RegistryDoc::delta_bytes`]): the header, the authoritative rows that
/// changed, and the whole pending queue (small: unsent writes, coalesced).
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedDelta {
    v: u32,
    resync_epoch: u32,
    server_seq: u64,
    gc_floor: u64,
    clock: HlcClock,
    local_writes: bool,
    rows: Vec<RegistryRow>,
    pending: Vec<PendingBatch>,
    /// The writes waiting for the group key — the whole list, like
    /// `pending` beside it. Additive — older deltas default to empty.
    #[serde(default)]
    held: Vec<RowOp>,
    /// The plaintext mirror this delta carries: the rows in `rows`, plus the
    /// rows whose plaintext changed since the last save — the same rows,
    /// their plaintext, so a delta save keeps the local copy readable
    /// without the group key.
    #[serde(default)]
    plain: PlainMirror,
}

/// The local registry replica. Pure data — no I/O, no async; the transport
/// (`nia_sync::RegistryClient`) and the engine host drive it under a lock.
pub struct RegistryDoc {
    device_id: String,
    /// kind → id → row (server truth).
    authoritative: HashMap<String, HashMap<String, RegistryRow>>,
    server_seq: u64,
    gc_floor: u64,
    clock: HlcClock,
    pending: Vec<PendingBatch>,
    /// No server will ever ack (local profile): writes fold straight into
    /// `authoritative` — queueing them grew `pending` without bound (a field
    /// snapshot held 178k never-acked batches for 289 rows). Runtime mode,
    /// set by the host; not persisted.
    local_only: bool,
    /// Writes of user content this device cannot seal yet: it is in a group
    /// but holds no key, so the value must not reach the relay in the clear
    /// — nor as a null, which would overwrite the good value another device
    /// wrote. They wait here until the key arrives (see
    /// [`Self::release_held`]). Persisted: a restart must not lose them.
    held: Vec<RowOp>,
    /// Writes were folded into `authoritative` that no server has seen. If
    /// an edge ever attaches to this replica, every row re-seeds once (see
    /// [`Self::set_local_only`]). Persisted.
    local_writes: bool,
    /// Bumped on every mutation (local or applied) — the engine host converts
    /// this into watch-channel publishes and snapshot debounces.
    generation: u64,
    /// Parsed typed lists, kept up to date row by row (see `row_cache`).
    cache: std::sync::Mutex<row_cache::RowCache>,
    /// Authoritative rows changed since the last save; `None` after a change
    /// to every row (a full replace), which only a whole save records.
    unsaved: Option<HashSet<(String, String)>>,
    /// How many row changes this replica has recorded. While `unsaved` is
    /// `None` a change leaves no other trace, so this is what tells a whole
    /// save whether anything landed behind its snapshot (see
    /// [`Self::mark_saved_at`]). Atomic because taking a snapshot needs
    /// `&self` (the snapshot is taken under the lock the caller holds, and
    /// so is recording it saved).
    rows_touched: std::sync::atomic::AtomicU64,
    /// `rows_touched` when the last whole snapshot was taken.
    rows_touched_at_snapshot: std::sync::atomic::AtomicU64,
    /// Rows parsed by typed reads so far (diagnostics and tests).
    rows_parsed: std::sync::atomic::AtomicU64,
    /// `(generation, digest)` — probes ask every minute and most of them
    /// land on an unchanged table; hashing thousands of rows under the doc
    /// lock each time would stall local writes for no new information.
    digest_cache: std::sync::Mutex<Option<(u64, u64)>>,
    /// `(generation, digest)` of [`Self::digest_public`] — the digest that
    /// ignores private field values, which is the one the relay can agree on
    /// now that the local copy is plaintext.
    digest_public_cache: std::sync::Mutex<Option<(u64, u64)>>,
    /// Seals user-content fields before they reach a replica the relay sees;
    /// reads open them again ([`FieldCodec`]).
    codec: Arc<dyn FieldCodec>,
    /// The plaintext behind every private field this device has read or
    /// written — the LOCAL copy, so a local read never needs the group key.
    ///
    /// The rows hold the sealed copies (the relay's bytes; the room's
    /// content digest is computed over them). This mirror keeps the
    /// plaintext next to them, keyed by the clock of the write it belongs
    /// to, so it survives the key being replaced, lost, or held by a device
    /// this one does not know about — a local read of an old chat must not
    /// stop working because the group moved on.
    plain: std::sync::Mutex<PlainState>,
}

impl RegistryDoc {
    pub fn new(device_id: impl Into<String>) -> Self {
        Self {
            device_id: device_id.into(),
            authoritative: HashMap::new(),
            server_seq: 0,
            gc_floor: 0,
            clock: HlcClock::default(),
            pending: Vec::new(),
            local_only: false,
            local_writes: false,
            held: Vec::new(),
            generation: 0,
            cache: std::sync::Mutex::new(row_cache::RowCache::default()),
            unsaved: Some(HashSet::new()),
            rows_touched: std::sync::atomic::AtomicU64::new(0),
            rows_touched_at_snapshot: std::sync::atomic::AtomicU64::new(0),
            rows_parsed: std::sync::atomic::AtomicU64::new(0),
            digest_cache: std::sync::Mutex::new(None),
            digest_public_cache: std::sync::Mutex::new(None),
            codec: Arc::new(PlainFields),
            plain: std::sync::Mutex::new(PlainState::default()),
        }
    }

    /// Seal user-content fields with `codec` before they reach the replica.
    ///
    /// Called once the device holds a group key. Rows already stored stay as
    /// they are (possibly plaintext); the cache is rebuilt so the next read
    /// sees the opened values.
    ///
    /// The plaintext mirror is KEPT: a new codec (a new group key) must not
    /// take the local history with it. What the old key sealed is still
    /// readable here — the mirror already holds its plaintext.
    pub fn set_field_codec(&mut self, codec: Arc<dyn FieldCodec>) {
        self.codec = codec;
        // Rows that came from an older build (or arrived while this device
        // had no key) hold sealed envelopes. Now that a codec is in hand,
        // open them: from here on the local replica is plaintext, and the
        // next save writes it that way.
        let codec = self.codec.clone();
        for by_id in self.authoritative.values_mut() {
            for row in by_id.values_mut() {
                open_row_private_with(codec.as_ref(), row);
            }
        }
        // A codec that can seal means the key is here: the writes that
        // waited for it can go out.
        self.release_held();
        self.touch_everything();
        self.generation = self.generation.wrapping_add(1);
    }

    // ── the plaintext mirror ───────────────────────────────────────────────

    /// Remember the plaintext of a private field, with the clock of the
    /// write it belongs to.
    fn remember_plain(&self, kind: &str, id: &str, field: &str, value: Value, clock: &str) {
        let mut plain = self
            .plain
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        plain.counter += 1;
        let version = plain.counter;
        plain.versions.insert((kind.to_owned(), id.to_owned()), version);
        plain
            .map
            .entry(kind.to_owned())
            .or_default()
            .entry(id.to_owned())
            .or_default()
            .insert(
                field.to_owned(),
                PlainField {
                    value,
                    clock: clock.to_owned(),
                },
            );
    }

    /// The plaintext this device holds for a private field — but only when it
    /// belongs to the very value the row holds (the same clock).
    fn remembered_plain(
        &self,
        kind: &str,
        id: &str,
        field: &str,
        clock: &str,
    ) -> Option<Value> {
        let plain = self
            .plain
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        plain
            .map
            .get(kind)
            .and_then(|ids| ids.get(id))
            .and_then(|fields| fields.get(field))
            .filter(|entry| entry.clock == clock)
            .map(|entry| entry.value.clone())
    }

    /// Replace a row's mirrored plaintext wholesale (a save that carries it).
    fn set_plain_row(&self, kind: &str, id: &str, fields: BTreeMap<String, PlainField>) {
        let mut plain = self
            .plain
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let by_id = plain.map.entry(kind.to_owned()).or_default();
        if fields.is_empty() {
            by_id.remove(id);
        } else {
            by_id.insert(id.to_owned(), fields);
        }
    }

    /// Forget a row's mirrored plaintext: the row is gone (a delete, or a
    /// group's rows leaving with its membership) and its content must not
    /// outlive it on this device.
    fn forget_plain(&self, kind: &str, id: &str) {
        let mut plain = self
            .plain
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(ids) = plain.map.get_mut(kind) {
            ids.remove(id);
            if ids.is_empty() {
                plain.map.remove(kind);
            }
        }
        plain.versions.remove(&(kind.to_owned(), id.to_owned()));
    }

    /// The whole mirror, as a whole save carries it.
    ///
    /// A whole save carries every row, so everything the mirror holds goes
    /// with it: the rows it owes are saved with it.
    fn plain_snapshot(&self) -> PlainMirror {
        let mut plain = self
            .plain
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        plain.captured = plain.versions.clone();
        plain.map.clone()
    }

    /// The mirror a delta save carries: the rows it carries, plus the rows
    /// whose plaintext changed since the last save (a read that opened a
    /// sealed value mirrors it without changing the row).
    fn plain_for_save(&self, rows: &[RegistryRow]) -> PlainMirror {
        let mut plain = self
            .plain
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut keys: HashSet<(String, String)> = rows
            .iter()
            .map(|row| (row.kind.clone(), row.id.clone()))
            .collect();
        keys.extend(plain.versions.keys().cloned());
        let mut out = PlainMirror::new();
        for (kind, id) in keys {
            let fields = plain
                .map
                .get(&kind)
                .and_then(|ids| ids.get(&id))
                .cloned()
                .unwrap_or_default();
            out.entry(kind).or_default().insert(id, fields);
        }
        plain.captured = plain.versions.clone();
        out
    }

    /// The value of a private field as this device reads it.
    ///
    /// The mirror first: the plaintext this device already holds, when it is
    /// the very value the row holds. Otherwise the sealed value is opened
    /// now — with whatever key this device has — and the result is mirrored,
    /// so the next read (and every later one) needs no key at all.
    fn private_value(
        &self,
        kind: &str,
        id: &str,
        field: &str,
        stored: &Value,
        clock: &str,
    ) -> Value {
        if let Some(value) = self.remembered_plain(kind, id, field, clock) {
            return value;
        }
        let opened = self.codec.open(field, stored);
        if really_opened(stored, &opened) {
            self.remember_plain(kind, id, field, opened.clone(), clock);
        }
        opened
    }

    /// Mirror the plaintext behind every sealed private field of a row this
    /// device can open (with the key it holds now).
    ///
    /// A value sealed under a key this device does not have stays
    /// unreadable — that is the one thing the group key cannot fix. It is
    /// kept as the sealed envelope, not as a wrong value.
    fn remember_row_plain(&self, row: &RegistryRow) {
        for (field, value) in &row.fields {
            if !private_field(&row.kind, field) {
                continue;
            }
            let clock = row.clocks.get(field).map(String::as_str).unwrap_or("");
            // Already mirrored for this very write: nothing to open again.
            if self
                .remembered_plain(&row.kind, &row.id, field, clock)
                .is_some()
            {
                continue;
            }
            let opened = self.codec.open(field, value);
            if really_opened(value, &opened) {
                self.remember_plain(&row.kind, &row.id, field, opened, clock);
            }
        }
    }

    // ── change tracking ─────────────────────────────────────────────────────

    fn cache_mut(&mut self) -> &mut row_cache::RowCache {
        self.cache.get_mut().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// A row changed: bump what a save reads to tell whether one landed
    /// behind its snapshot (see [`Self::mark_saved_at`]).
    fn row_touched(&self) {
        self.rows_touched
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    /// Whether a row changed since the last whole snapshot was taken.
    fn rows_touched_since_snapshot(&self) -> bool {
        use std::sync::atomic::Ordering::Relaxed;
        self.rows_touched.load(Relaxed) != self.rows_touched_at_snapshot.load(Relaxed)
    }

    /// An authoritative row changed: its overlay, and what a save owes.
    fn touch_row(&mut self, kind: &str, id: &str) {
        self.cache_mut().touch(kind, id);
        self.row_touched();
        if let Some(unsaved) = &mut self.unsaved {
            unsaved.insert((kind.to_owned(), id.to_owned()));
        }
    }

    /// Pending ops on a row changed: its overlay (pending is saved whole).
    fn touch_overlay(&mut self, kind: &str, id: &str) {
        self.cache_mut().touch(kind, id);
    }

    fn touch_ops<'a>(&mut self, ops: impl IntoIterator<Item = &'a RowOp>) {
        let keys: Vec<(String, String)> =
            ops.into_iter().map(|op| (op.kind.clone(), op.id.clone())).collect();
        for (kind, id) in keys {
            self.touch_overlay(&kind, &id);
        }
    }

    /// Every row may have changed.
    fn touch_everything(&mut self) {
        self.cache_mut().touch_all();
        self.row_touched();
        self.unsaved = None;
    }

    /// Changes whenever a row of `kind` may have changed: a publisher skips
    /// rebuilding lists whose kind is unchanged.
    pub fn kind_version(&self, kind: &str) -> u64 {
        self.cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .version(kind)
    }

    /// Rows parsed by typed reads so far (each read re-parses only rows that
    /// changed since the previous one).
    pub fn rows_parsed(&self) -> u64 {
        self.rows_parsed.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn device_id(&self) -> &str {
        &self.device_id
    }

    /// Sync cursor: the last server seq this replica has fully applied.
    pub fn cursor(&self) -> u64 {
        self.server_seq
    }

    /// Content digest of the authoritative rows — see [`digest_rows`].
    pub fn digest(&self) -> u64 {
        let mut cache = self
            .digest_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((generation, digest)) = *cache
            && generation == self.generation
        {
            return digest;
        }
        let digest = digest_rows(self.authoritative.values().flat_map(|m| m.values()));
        *cache = Some((self.generation, digest));
        digest
    }

    /// The table digest the relay can agree on: private field values are
    /// excluded, because this device stores their plaintext and the relay
    /// stores their sealed envelope.
    pub fn digest_public(&self) -> u64 {
        let mut cache = self
            .digest_public_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((generation, digest)) = *cache
            && generation == self.generation
        {
            return digest;
        }
        let digest = digest_rows_public(self.authoritative.values().flat_map(|m| m.values()));
        *cache = Some((self.generation, digest));
        digest
    }

    /// Writes were folded into the replica while no server was attached.
    pub fn local_writes(&self) -> bool {
        self.local_writes
    }

    /// The next hello must be a full one. A replica that found its rows
    /// disagreeing with the room's digest cannot repair that with a delta
    /// (the room would answer from the same cursor again): zero the cursor so
    /// `hello` asks for the whole table. Local rows the room lacks are still
    /// re-seeded by `apply_state`'s full branch.
    pub fn force_full_resync(&mut self) {
        self.server_seq = 0;
        self.gc_floor = 0;
        self.generation += 1;
    }

    /// Monotonic local change counter (any mutation bumps it).
    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    /// Total ops across pending batches (introspection/tests).
    pub fn pending_ops_len(&self) -> usize {
        self.pending.iter().map(|b| b.ops.len()).sum()
    }

    /// Switch local-only mode (see the `local_only` field). Entering it folds
    /// any queued batches into `authoritative` — nothing can be in flight
    /// without a transport. Leaving it after local-only writes re-seeds every
    /// row with its ORIGINAL clocks (the server may hold some of them with
    /// older values; a full `state` replace would otherwise drop the newer
    /// local ones), exactly like the server-behind recovery in
    /// [`Self::apply_state`]. Call before a transport attaches.
    pub fn set_local_only(&mut self, local_only: bool) {
        self.local_only = local_only;
        if local_only {
            let pending = std::mem::take(&mut self.pending);
            if pending.is_empty() {
                return;
            }
            self.touch_ops(pending.iter().flat_map(|b| &b.ops));
            let ops: usize = pending.iter().map(|b| b.ops.len()).sum();
            tracing::info!(
                batches = pending.len(),
                ops,
                "registry: folded queued writes into the local-only replica"
            );
            self.generation += 1;
            self.local_writes = true;
            for batch in pending {
                for op in &batch.ops {
                    self.fold_op(op);
                }
            }
        } else if self.local_writes {
            self.local_writes = false;
            let seed: Vec<RowOp> = self
                .authoritative
                .values()
                .flat_map(|m| m.values())
                .map(row_to_seed_op)
                .collect();
            self.enqueue_ops(seed);
        }
    }

    /// Apply one op straight to the authoritative row — the same step the
    /// overlay replays, made permanent.
    fn fold_op(&mut self, op: &RowOp) {
        let row = self.authoritative.get(&op.kind).and_then(|m| m.get(&op.id));
        if let (Some(next), true) = apply_op_by(row, op, Some(self.device_id())) {
            self.put_authoritative(next);
        }
    }

    /// The rows another device wrote, dropped from this device's registry.
    ///
    /// A device that is removed from its group keeps the group's rows in its
    /// local registry: they were the group's, and the group is not this
    /// device's any more. They are not this device's work — and they must
    /// not travel into the next group it joins, because a row the server
    /// has not seen is re-seeded into whatever group this device talks to
    /// next.
    ///
    /// So they go: the chats and sessions of other devices leave this
    /// device's registry, and only this device's own rows are left. The
    /// relay still holds them — a device that joins the group again gets
    /// them back.
    ///
    /// Nothing is written to the relay: this is not a delete, it is the end
    /// of this device's membership. A delete op would take another
    /// device's rows away from everybody.
    pub fn drop_foreign_rows(&mut self, device_id: &str) -> usize {
        let mut dropped = 0;
        let mut gone: Vec<(String, String)> = Vec::new();
        for kind in [KIND_CHATS, KIND_SESSIONS] {
            let Some(rows) = self.authoritative.get_mut(kind) else {
                continue;
            };
            let foreign: Vec<String> = rows
                .iter()
                .filter(|(_, row)| {
                    row.fields
                        .get("deviceId")
                        .and_then(Value::as_str)
                        .is_some_and(|owner| owner != device_id)
                })
                .map(|(id, _)| id.clone())
                .collect();
            for id in &foreign {
                rows.remove(id);
                gone.push((kind.to_string(), id.clone()));
            }
            dropped += foreign.len();
        }
        // The plaintext behind those rows leaves with them.
        for (kind, id) in &gone {
            self.forget_plain(kind, id);
        }
        if dropped > 0 {
            // A removal is not a row delta: only a whole snapshot can record
            // that a row is gone.
            self.touch_everything();
            self.generation = self.generation.wrapping_add(1);
        }
        dropped
    }

    // ── persistence ─────────────────────────────────────────────────────────

    // (see PersistedState::resync_epoch)

    pub fn to_bytes(&self) -> Result<Vec<u8>, DocError> {
        // What the snapshot holds, for `mark_saved_at`: a row written after
        // this point is not in it.
        self.rows_touched_at_snapshot.store(
            self.rows_touched.load(std::sync::atomic::Ordering::Relaxed),
            std::sync::atomic::Ordering::Relaxed,
        );
        let rows = self
            .authoritative
            .values()
            .flat_map(|m| m.values().cloned())
            .collect();
        let state = PersistedState {
            v: 1,
            resync_epoch: CURRENT_RESYNC_EPOCH,
            device_id: self.device_id.clone(),
            server_seq: self.server_seq,
            gc_floor: self.gc_floor,
            clock: self.clock.clone(),
            local_writes: self.local_writes,
            rows,
            pending: self.pending.clone(),
            held: self.held.clone(),
            plain: self.plain_snapshot(),
        };
        Ok(serde_json::to_vec(&state)?)
    }

    // ── incremental saves ───────────────────────────────────────────────────

    /// The changes since the last save ([`Self::mark_saved`]), to store after
    /// the last whole snapshot; `None` when only a whole snapshot can record
    /// them (a full replace changed every row). A local session-status write
    /// becomes one row here instead of the whole registry.
    pub fn delta_bytes(&self) -> Result<Option<Vec<u8>>, DocError> {
        let Some(unsaved) = &self.unsaved else {
            return Ok(None);
        };
        let rows: Vec<RegistryRow> = unsaved
            .iter()
            .filter_map(|(kind, id)| self.authoritative.get(kind)?.get(id).cloned())
            .collect();
        let delta = PersistedDelta {
            v: 1,
            resync_epoch: CURRENT_RESYNC_EPOCH,
            server_seq: self.server_seq,
            gc_floor: self.gc_floor,
            clock: self.clock.clone(),
            local_writes: self.local_writes,
            plain: self.plain_for_save(&rows),
            rows,
            pending: self.pending.clone(),
            held: self.held.clone(),
        };
        Ok(Some(serde_json::to_vec(&delta)?))
    }

    /// A save (whole or delta) recorded everything up to now.
    ///
    /// This is the caller that holds the lock from the snapshot to the write:
    /// nothing can have been written in between, so nothing is still owed —
    /// not even when the snapshot had to be written whole (the previous
    /// `unsaved` was `None`). Deferring to [`Self::mark_saved_at`] with a
    /// `None` mark would mean the opposite: that the snapshot was taken
    /// before the last write and does not carry it.
    pub fn mark_saved(&mut self) {
        self.unsaved = Some(HashSet::new());
        self.mark_plain_saved();
    }

    /// The rows a snapshot about to be written carries, for
    /// [`Self::mark_saved_at`]: a save that writes outside this replica's
    /// lock must clear only what its snapshot held, not what was written to
    /// the replica while the disk was writing.
    pub fn unsaved_mark(&self) -> Option<HashSet<(String, String)>> {
        self.unsaved.clone()
    }

    /// Whether a delta would carry anything. A retired save timer after an
    /// explicit flush used to append an empty row delta for every wake; that
    /// is a real store write (and counted as a delta) for no change.
    pub fn has_unsaved_changes(&self) -> bool {
        if !self.pending.is_empty() || !self.held.is_empty() {
            return true;
        }
        match &self.unsaved {
            None => true,
            Some(rows) => {
                if !rows.is_empty() {
                    return true;
                }
                let plain = self
                    .plain
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                !plain.versions.is_empty()
            }
        }
    }

    /// A save written from a snapshot taken at `mark` recorded everything
    /// that was unsaved then. What was written after the snapshot is still
    /// owed, so the next save carries it.
    ///
    /// A snapshot that had to be whole (`unsaved` was `None`) cannot tell
    /// which rows, if any, landed while it was being written: while the
    /// ledger is `None` nothing records rows at all ([`Self::touch_row`] only
    /// records onto a ledger that is `Some`). Answering `Some(HashSet::new())`
    /// would erase them — they would only reach the disk at the next whole
    /// rewrite, and be lost if the process died first. So the save stays
    /// whole instead, and the plaintext mirror is not told it was saved
    /// either (what it captured is behind this snapshot, not in it).
    ///
    /// Staying whole is only owed while a row may have landed behind the
    /// snapshot. With none, the snapshot holds the replica as it now stands,
    /// and going back to row-by-row tracking is exact — without that, one
    /// full replace would leave every later save whole.
    pub fn mark_saved_at(&mut self, mark: &Option<HashSet<(String, String)>>) {
        let Some(now) = self.unsaved.clone() else {
            if !self.rows_touched_since_snapshot() {
                self.unsaved = Some(HashSet::new());
                self.mark_plain_saved();
            }
            return;
        };
        self.unsaved = Some(match mark {
            Some(then) => now.difference(then).cloned().collect(),
            // The snapshot could only be written whole, and rows changed
            // after it was taken.
            None => now,
        });
        self.mark_plain_saved();
    }

    /// The rows the save carried are saved; a row whose plaintext changed
    /// again since is still owed and goes with the next save.
    fn mark_plain_saved(&mut self) {
        let mut plain = self
            .plain
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let captured = std::mem::take(&mut plain.captured);
        for (key, version) in captured {
            if plain.versions.get(&key) == Some(&version) {
                plain.versions.remove(&key);
            }
        }
    }

    /// The replica a whole snapshot plus its saved deltas hold. `chain` is
    /// the contiguous run of deltas (applied in order; the first that doesn't
    /// decode ends it), `tail` any rows after a break. Only the tail's
    /// pending writes are kept (they are local writes nothing else holds;
    /// replaying one is an idempotent LWW push); its rows and cursor are
    /// not, so the room resends what the cursor doesn't cover. Returns the
    /// replica and whether the whole chain applied (else the next save
    /// should be whole, to start a clean chain).
    pub fn from_saved(
        base: &[u8],
        chain: &[Vec<u8>],
        tail: &[Vec<u8>],
        device_id: &str,
    ) -> Result<(Self, bool), DocError> {
        let state: PersistedState = serde_json::from_slice(base)?;
        let mut doc = Self::from_state(state, device_id)?;
        // Rows after a break: past an undecodable delta, plus the store's tail.
        let mut after_break: Vec<&Vec<u8>> = Vec::new();
        for (i, bytes) in chain.iter().enumerate() {
            match serde_json::from_slice::<PersistedDelta>(bytes) {
                Ok(delta) if delta.v == 1 => doc.apply_delta(delta),
                _ => {
                    tracing::warn!(at = i, deltas = chain.len(), "registry delta did not decode; loading up to the one before it");
                    after_break.extend(&chain[i + 1..]);
                    after_break.push(bytes); // counted as a break, not kept
                    break;
                }
            }
        }
        after_break.extend(tail);
        let clean = after_break.is_empty();
        if !clean {
            let mut known: HashSet<String> = doc.pending.iter().map(|b| b.batch.clone()).collect();
            for bytes in after_break {
                if let Ok(delta) = serde_json::from_slice::<PersistedDelta>(bytes) {
                    for batch in delta.pending {
                        if known.insert(batch.batch.clone()) {
                            // A batch read back from the persisted delta was
                            // written before the byte cap existed (or by a
                            // client that did not know it), so it can be
                            // over the cap the relay reads bodies under.
                            // Pushing it as it is makes the relay drop the
                            // connection instead of answering, and the
                            // client retries the same oversized batch for
                            // ever. Re-chunk it here.
                            doc.push_batch_unchecked(batch);
                        }
                    }
                }
            }
        }
        doc.coalesce_loaded();
        doc.unsaved = Some(HashSet::new());
        Ok((doc, clean))
    }

    fn apply_delta(&mut self, delta: PersistedDelta) {
        self.server_seq = if delta.resync_epoch < CURRENT_RESYNC_EPOCH {
            0
        } else {
            delta.server_seq
        };
        self.gc_floor = delta.gc_floor;
        self.clock = delta.clock;
        self.local_writes = delta.local_writes;
        // A batch in the delta was written before the relay's body cap
        // existed (or by a client that did not know it), so it can be over
        // it. Pushing it as it is makes the relay drop the connection
        // instead of answering, and the client retries the same oversized
        // batch for ever — the queue never moves. Re-chunk it here.
        //
        // The delta's queue REPLACES this one (it is the whole truth since
        // the last save), so it is cleared first.
        self.pending.clear();
        for batch in delta.pending {
            self.push_batch_unchecked(batch);
        }
        // The held writes, like the pending queue, are the whole truth since
        // the last save: the delta's list replaces this one.
        self.held = delta.held;
        for row in delta.rows {
            self.put_authoritative(row);
        }
        // The rows' plaintext, as saved: it outlives the key that sealed it.
        for (kind, ids) in delta.plain {
            for (id, fields) in ids {
                self.set_plain_row(&kind, &id, fields);
            }
        }
        self.cache_mut().touch_all();
    }

    pub fn from_bytes(bytes: &[u8], device_id: &str) -> Result<Self, DocError> {
        let state: PersistedState = serde_json::from_slice(bytes)?;
        let mut doc = Self::from_state(state, device_id)?;
        doc.coalesce_loaded();
        Ok(doc)
    }

    fn from_state(state: PersistedState, device_id: &str) -> Result<Self, DocError> {
        if state.v != 1 {
            return Err(DocError::Schema(format!(
                "unknown registry snapshot version {}",
                state.v
            )));
        }
        let mut doc = Self::new(device_id);
        // One-shot healing resync: snapshots from before a cursor-integrity
        // fix may have a cursor that JUMPED past rows this replica never
        // applied (the ack/gap bugs above) — those rows are invisible and no
        // amount of ordinary syncing refetches them. Zeroing the cursor once
        // forces the next hello/pull to return full state; local rows are
        // kept (and local-only ones re-seed through apply_state's full path).
        if state.resync_epoch < CURRENT_RESYNC_EPOCH {
            doc.server_seq = 0;
        } else {
            doc.server_seq = state.server_seq;
        }
        doc.gc_floor = state.gc_floor;
        doc.clock = state.clock;
        doc.local_writes = state.local_writes;
        // The writes that waited for the group key come back with the
        // snapshot: a restart must not lose them.
        doc.held = state.held;
        // The plaintext mirror comes back with the snapshot: the local copy
        // of every private field stays readable without the group key.
        for (kind, ids) in state.plain {
            for (id, fields) in ids {
                doc.set_plain_row(&kind, &id, fields);
            }
        }
        // A batch in the snapshot was written before the relay's body cap
        // existed (or by a client that did not know it), so it can be over
        // it. Re-chunk it here — see [`RegistryDoc::push_batch_unchecked`].
        for batch in state.pending {
            doc.push_batch_unchecked(batch);
        }
        for row in state.rows {
            doc.authoritative
                .entry(row.kind.clone())
                .or_default()
                .insert(row.id.clone(), row);
        }
        Ok(doc)
    }

    /// Nothing is in flight after a load, so the whole queue coalesces —
    /// this shrinks snapshots bloated before coalescing existed (178k
    /// batches → one op per touched row). The host persists the result.
    fn coalesce_loaded(&mut self) {
        let before = self.pending_ops_len();
        if self.coalesce_unsent() > 0 {
            tracing::info!(
                before,
                after = self.pending_ops_len(),
                batches = self.pending.len(),
                "registry: compacted queued writes on load"
            );
        }
    }

    // ── server frames ───────────────────────────────────────────────────────

    /// Apply a hello `state` frame. See [`StateOutcome`] for the three shapes.
    pub fn apply_state(
        &mut self,
        seq: u64,
        full: bool,
        gc_floor: u64,
        rows: Vec<RegistryRow>,
    ) -> StateOutcome {
        self.generation += 1;
        if !full {
            for row in rows {
                self.put_authoritative(row);
            }
            self.server_seq = seq;
            self.gc_floor = gc_floor;
            return StateOutcome::Delta;
        }
        if seq < self.server_seq {
            // The server lost state (reset/wipe). Local rows are the only
            // copy: keep them and re-seed the server with ORIGINAL clocks.
            let seed: Vec<RowOp> = self
                .authoritative
                .values()
                .flat_map(|m| m.values())
                .map(row_to_seed_op)
                .collect();
            for row in rows {
                self.put_authoritative(row);
            }
            self.server_seq = seq;
            self.gc_floor = gc_floor;
            if !seed.is_empty() {
                self.enqueue_ops(seed);
            }
            return StateOutcome::Reseeded;
        }
        // Full replace — but local rows the server never saw (e.g. it
        // GC-jumped our cursor while we held unseeded rows) re-seed too, and
        // so does a row whose local clocks are NEWER than the room's copy:
        // that is the room having lost (or rolled back) a row this replica
        // already wrote, and replacing it silently would roll the device back
        // to the room's stale copy for good. Per-field clocks make the seed a
        // merge, not an overwrite, so no room field is lost.
        let mut incoming: HashMap<String, HashMap<String, RegistryRow>> = HashMap::new();
        let codec = self.codec.clone();
        for mut row in rows {
            // The room's rows arrive sealed; store them as plaintext, the way
            // every other write lands on this device.
            open_row_private_with(codec.as_ref(), &mut row);
            incoming
                .entry(row.kind.clone())
                .or_default()
                .insert(row.id.clone(), row);
        }
        let mut seed: Vec<RowOp> = Vec::new();
        for (kind, by_id) in &self.authoritative {
            for (id, row) in by_id {
                let room = incoming.get(kind).and_then(|m| m.get(id));
                if room.is_none_or(|room| row.max_clock() > room.max_clock()) {
                    seed.push(row_to_seed_op(row));
                }
            }
        }
        // The room's rows replace the local ones: mirror their plaintext
        // while this device can still open them.
        for rows in incoming.values() {
            for row in rows.values() {
                self.remember_row_plain(row);
            }
        }
        self.authoritative = incoming;
        self.touch_everything();
        self.server_seq = seq;
        self.gc_floor = gc_floor;
        if seed.is_empty() {
            StateOutcome::Replaced
        } else {
            self.enqueue_ops(seed);
            StateOutcome::Reseeded
        }
    }

    /// Apply a `rows` broadcast (merged truth for the touched rows).
    /// Apply one broadcast batch. Returns `false` on a SEQ GAP — frames
    /// between the cursor and this batch were missed (a hibernating DO, a
    /// half-dead socket): the rows still apply (fresh data), but the cursor
    /// holds so the caller can resync (reconnect → hello/pull from the true
    /// cursor backfills the window). Advancing across a gap made the missed
    /// rows permanently invisible.
    #[must_use]
    pub fn apply_rows(&mut self, seq: u64, rows: Vec<RegistryRow>) -> bool {
        self.generation += 1;
        for row in rows {
            self.put_authoritative(row);
        }
        if seq > self.server_seq + 1 {
            return false;
        }
        if seq > self.server_seq {
            self.server_seq = seq;
        }
        true
    }

    /// Retire an acked batch; returns whether it existed.
    ///
    /// Deliberately does NOT advance the sync cursor: the ack's `seq` is OUR
    /// batch's position, and other devices' batches may sit between the
    /// cursor and it. Jumping the cursor skipped those forever — on the
    /// HTTPS transport the very next pull used the jumped cursor, so a
    /// device that pushed anything (a seen-marker was enough) while behind
    /// permanently missed every row its peers wrote since its last sync
    /// (field incident: new sessions never appeared in a laptop's sidebar
    /// while updates to already-known rows kept flowing). The cursor only
    /// advances with actual row payloads (state/pull/contiguous broadcasts);
    /// re-pulling our own batch is an idempotent LWW no-op.
    pub fn ack_batch(&mut self, batch: &str, _seq: u64) -> bool {
        let before = self.pending.len();
        let acked: Vec<RowOp> = self
            .pending
            .iter()
            .filter(|b| b.batch == batch)
            .flat_map(|b| b.ops.iter().cloned())
            .collect();
        self.pending.retain(|b| b.batch != batch);
        self.touch_ops(&acked);
        if self.pending.len() != before {
            self.generation += 1;
            true
        } else {
            false
        }
    }

    /// Re-seed rows the room does not have, as the room asked us to.
    ///
    /// A push ack lists every `update` the room could not apply because it
    /// never saw the row (an `update` never creates one). Retiring that batch
    /// as usual would take the optimistic value with it — the write "flashes
    /// and comes back", the field incident of restored chats that could not be
    /// archived. The row goes back out as ONE upsert carrying this device's
    /// view of it (pending writes included) and its ORIGINAL per-field clocks,
    /// so the value on screen is the value the room keeps and no other device's
    /// newer write is overwritten. Returns how many rows were queued.
    pub fn reseed_rows(&mut self, rows: &[(String, String)]) -> usize {
        let seeds: Vec<RowOp> = rows
            .iter()
            .filter_map(|(kind, id)| self.overlay_row_or_tombstone(kind, id))
            .map(|row| row_to_seed_op(&row))
            .collect();
        let queued = seeds.len();
        if queued > 0 {
            self.enqueue_ops(seeds);
        }
        queued
    }

    /// Batches to push: everything not already in flight on this connection.
    pub fn take_pushable(&mut self) -> Vec<PendingBatch> {
        // The key may have arrived since the last push: the writes that
        // waited for it go out now.
        self.release_held();
        let mut out = Vec::new();
        for batch in &mut self.pending {
            if !batch.in_flight {
                batch.in_flight = true;
                out.push(batch.clone());
            }
        }
        out
    }

    /// Connection dropped: everything unacked becomes pushable again.
    pub fn mark_disconnected(&mut self) {
        for batch in &mut self.pending {
            batch.in_flight = false;
        }
    }

    /// Put one batch back on the queue.
    ///
    /// A batch the wire could not carry — every write in it is user content
    /// this device cannot seal right now — goes back to waiting instead of
    /// being pushed as an empty frame (the room refuses those, and a refused
    /// frame never retires the batch: the queue would stand still for ever).
    pub fn release_batch(&mut self, batch: &str) {
        if let Some(found) = self.pending.iter_mut().find(|b| b.batch == batch) {
            found.in_flight = false;
        }
    }

    fn put_authoritative(&mut self, mut row: RegistryRow) {
        self.touch_row(&row.kind, &row.id);
        if row.deleted {
            // A tombstone keeps no content, and neither does the mirror: a
            // deleted chat must leave nothing of itself on this device.
            self.forget_plain(&row.kind, &row.id);
        } else {
            // A row the room holds arrives sealed. Open it here so the local
            // replica (and every snapshot of it) holds plaintext: the disk a
            // person owns must not need the group key to be read. A device
            // that has no key yet keeps the envelope as it is — the plaintext
            // arrives with the key, not with a wrong value.
            self.open_row_private(&mut row);
            self.remember_row_plain(&row);
        }
        self.authoritative
            .entry(row.kind.clone())
            .or_default()
            .insert(row.id.clone(), row);
    }

    /// Replace every sealed private field of `row` with its plaintext, when
    /// this device's codec can open it.
    fn open_row_private(&self, row: &mut RegistryRow) {
        open_row_private_with(self.codec.as_ref(), row);
    }

    // ── local writes ────────────────────────────────────────────────────────

    fn now_ms() -> i64 {
        Utc::now().timestamp_millis()
    }

    fn next_hlc(&mut self) -> String {
        let device = self.device_id.clone();
        self.clock.next(Self::now_ms(), &device)
    }

    fn enqueue_ops(&mut self, mut ops: Vec<RowOp>) {
        if ops.is_empty() {
            return;
        }
        // The room rejects a batch that holds an op over its per-op cap, and
        // with it the WHOLE batch — the same permanent wedge as an oversized
        // batch. One op that does not fit is dropped on its own instead: the
        // rest of the queue keeps moving, and the row that lost the write is
        // a divergence the local copy still holds.
        ops.retain(|op| {
            let fits = fits_op_budget(op);
            if !fits {
                tracing::warn!(
                    kind = %op.kind,
                    id = %op.id,
                    bytes = op_bytes(op),
                    "registry: op is over the room's per-op cap; dropped"
                );
            }
            fits
        });
        if ops.is_empty() {
            return;
        }
        // The private half of a write this device cannot seal yet waits for
        // the key; the public half goes on its way.
        let (ops, held) = self.split_unsealable(ops);
        if self.local_only {
            self.generation += 1;
            self.local_writes = true;
            for op in &ops {
                self.fold_op(op);
            }
            for op in &held {
                self.fold_op(op);
            }
            return;
        }
        if !held.is_empty() {
            self.touch_ops(&held);
            self.held.extend(held);
            tracing::debug!(
                count = self.held.len(),
                "registry: user content waits for the group key"
            );
        }
        if ops.is_empty() {
            // Everything about these writes is user content this device
            // cannot seal yet. The local replica already holds them; only
            // the wire waits.
            self.generation += 1;
            return;
        }
        self.touch_ops(&ops);
        // The registry room rejects any batch over its op cap (500), and a
        // rejected batch is a PERMANENT wedge: error frames carry no batch
        // id, so the client can never retire it — it replays and fails on
        // every reconnect, and every write queued behind it (session-status
        // rows included) never propagates again. `delete_space` on a
        // ≥250-chat space minted exactly such a batch. Chunk here so no
        // writer can ever produce one; chunks apply in order, each
        // atomically (only cross-chunk atomicity is given up).
        //
        // The op cap is not the only limit: the push route reads the body
        // into memory under a byte cap, and a body over it is refused
        // outright — which wedges the queue just as hard, because a full
        // re-seed is ~96 KB while the cap was 64 KB, and 400 ops of chat
        // and session rows are over 64 KB on their own. Chunk by op count
        // AND by serialized bytes.
        const MAX_OPS_PER_BATCH: usize = 400;
        self.generation += 1;
        self.chunk_into_batches(ops, MAX_OPS_PER_BATCH);
        self.coalesce_unsent();
    }

    /// Split the ops this device cannot put on the wire yet.
    ///
    /// A private field (a chat's title, a workspace path) can only leave the
    /// device sealed. A device that is in a group but holds no key yet cannot
    /// seal it: the value must not reach the relay in the clear, and it must
    /// not reach it as `null` either — a null is a write, and it would
    /// overwrite the good value another device wrote, with a newer clock.
    ///
    /// The public half of such an op goes on its way; the private half waits
    /// in [`Self::held`] until the key arrives.
    fn split_unsealable(&self, ops: Vec<RowOp>) -> (Vec<RowOp>, Vec<RowOp>) {
        if self.codec.can_seal() {
            return (ops, Vec::new());
        }
        let mut ready = Vec::with_capacity(ops.len());
        let mut held = Vec::new();
        for op in ops {
            let Some(set) = op.set.as_ref() else {
                ready.push(op);
                continue;
            };
            let mut private = BTreeMap::new();
            let mut public = BTreeMap::new();
            for (field, value) in set {
                if private_field(&op.kind, field) {
                    private.insert(field.clone(), value.clone());
                } else {
                    public.insert(field.clone(), value.clone());
                }
            }
            if private.is_empty() {
                ready.push(op);
                continue;
            }
            if public.is_empty() {
                // Every field of this write is user content: the whole op
                // waits, so the row reaches the room with its content when
                // the key does.
                held.push(op);
                continue;
            }
            ready.push(op_with_fields(&op, public));
            held.push(op_with_fields(&op, private));
        }
        (ready, held)
    }

    /// The writes waiting for the group key.
    pub fn held_len(&self) -> usize {
        self.held.len()
    }

    /// Move the writes that can go on the wire now out of the held list.
    ///
    /// The key arrives after the join — a member wraps it and the relay
    /// carries it — so a device that wrote user content before it had the
    /// key holds those writes until now. The local replica already holds
    /// them; this is what finally tells the room.
    fn release_held(&mut self) {
        if self.held.is_empty() || !self.codec.can_seal() {
            return;
        }
        let held = std::mem::take(&mut self.held);
        tracing::info!(count = held.len(), "registry: the group key arrived; the held writes go out");
        self.enqueue_ops(held);
    }

    /// Split `ops` into batches that fit the relay's body cap, and queue
    /// them.
    ///
    /// The body is `{"batch":"…","ops":[…]}`, so it costs the envelope plus
    /// every op plus the commas between them. Only the ops were counted
    /// before, and the body then ran over the relay's cap by exactly the
    /// envelope — so the relay dropped the connection instead of answering,
    /// and the client retried the same oversized batch for ever.
    fn chunk_into_batches(&mut self, ops: Vec<RowOp>, max_ops_per_batch: usize) {
        let mut ops = ops;
        while !ops.is_empty() {
            let mut batch_ops: Vec<RowOp> = Vec::with_capacity(ops.len().min(max_ops_per_batch));
            let mut batch_bytes = BATCH_ENVELOPE_BYTES;
            let mut tail: Vec<RowOp> = Vec::new();
            for op in ops {
                // Every op after the first is preceded by a comma.
                let size = op_bytes(&op) + usize::from(!batch_ops.is_empty());
                let full = batch_ops.len() >= max_ops_per_batch
                    || (!batch_ops.is_empty() && batch_bytes + size > MAX_BATCH_BYTES);
                if full {
                    tail.push(op);
                } else {
                    batch_bytes += size;
                    batch_ops.push(op);
                }
            }
            // Batch ids only need device-lifetime uniqueness; the HLC of a
            // fresh tick provides exactly that without a rng dependency.
            let batch = format!("b-{}", self.next_hlc());
            self.pending.push(PendingBatch {
                batch,
                ops: batch_ops,
                in_flight: false,
            });
            ops = tail;
        }
    }

    /// Queue a batch that was read back from the persisted delta, re-chunking
    /// it if it is over the relay's body cap.
    ///
    /// A batch in the delta was written before the cap existed (or by a client
    /// that did not know it), so it can be over it. Pushing it as it is makes
    /// the relay drop the connection instead of answering, and the client
    /// retries the same oversized batch for ever — the queue never moves.
    fn push_batch_unchecked(&mut self, batch: PendingBatch) {
        /// The room's own cap on the ops in one batch.
        const MAX_OPS_PER_BATCH: usize = 400;
        let body_bytes = batch
            .ops
            .iter()
            .map(op_bytes)
            .sum::<usize>()
            .saturating_add(BATCH_ENVELOPE_BYTES)
            .saturating_add(batch.ops.len().saturating_sub(1));
        if body_bytes <= MAX_BATCH_BYTES && batch.ops.len() <= MAX_OPS_PER_BATCH {
            self.pending.push(batch);
            return;
        }
        tracing::warn!(
            bytes = body_bytes,
            ops = batch.ops.len(),
            "registry: a queued batch is over the relay's body cap; re-chunking it"
        );
        self.generation += 1;
        self.chunk_into_batches(batch.ops, MAX_OPS_PER_BATCH);
    }

    /// Collapse repeated writes to one row across the UNSENT tail of
    /// `pending` (everything after the last in-flight batch) into single ops
    /// via [`coalesce_ops`]; returns how many ops were folded away.
    ///
    /// The room treats a batch as a unit (`applyPushBatch` in
    /// `relay/src/registry-room.ts`): validated and committed atomically,
    /// one seq and one rows broadcast, and push notifications derived from
    /// each `sessions` row before vs after the WHOLE batch, labelled from the
    /// chat row after it. So:
    /// - only single-op batches (one local write each) take part. Multi-op
    ///   batches — cascade deletes, re-seeds, migration seeds — are written
    ///   as units and keep every op, in place;
    /// - a merged op lands at the LATER op's position and the earlier one is
    ///   removed. Moving an op later only reorders it against other rows,
    ///   which merge independently — except a session notification reads
    ///   its chat row, so a session op never moves past a chat op that
    ///   gates notifications, nor such a chat op past a session op;
    /// - session ops merge only when status and completed turn match, and
    ///   the first op of each such run (a potential notification) never
    ///   absorbs later ones: working→needs-input→working stays three ops,
    ///   while a run of keepalive touches folds into the run head plus one.
    ///   Then every batch the room applies yields the same notifications as
    ///   the unmerged queue (the merged follower can only re-cross the
    ///   staleness window once, exactly as the touches it replaces would).
    ///
    /// Ack safety: in-flight batches are never touched, so an ack always
    /// retires exactly what was pushed. A tail batch may still have been
    /// pushed on a dead connection (its late HTTPS ack can race a
    /// disconnect), so a batch that gained content takes a fresh id: a stale
    /// ack then retires nothing, and a removed batch's ack finds nothing.
    /// Re-pushing merged ops is an idempotent LWW replay.
    fn coalesce_unsent(&mut self) -> usize {
        let start = self
            .pending
            .iter()
            .rposition(|b| b.in_flight)
            .map_or(0, |i| i + 1);
        if self.pending.len().saturating_sub(start) < 2 {
            return 0;
        }
        let tail_ops: Vec<RowOp> = self.pending[start..]
            .iter()
            .flat_map(|b| b.ops.iter().cloned())
            .collect();
        let mut tail: Vec<(String, Vec<Option<RowOp>>, bool)> = self
            .pending
            .split_off(start)
            .into_iter()
            .map(|b| (b.batch, b.ops.into_iter().map(Some).collect(), false))
            .collect();
        // (kind, id) → (position of that row's latest live op in the tail,
        // whether that op heads a session-signal run).
        let mut last: HashMap<(String, String), ((usize, usize), bool)> = HashMap::new();
        // chat id → position of its latest notification-gating chat op.
        let mut gating_chat: HashMap<String, (usize, usize)> = HashMap::new();
        let mut folded = 0;
        for bi in 0..tail.len() {
            for oi in 0..tail[bi].1.len() {
                let Some(op) = tail[bi].1[oi].as_ref() else {
                    continue;
                };
                let here = (bi, oi);
                let key = (op.kind.clone(), op.id.clone());
                let prev = last
                    .get(&key)
                    .and_then(|&(at, head)| Some((at, head, tail[at.0].1[at.1].as_ref()?)));
                let session = op.kind == KIND_SESSIONS;
                let head = session
                    && prev.is_none_or(|(_, _, p)| {
                        p.op == OpKind::Delete || session_signal(p) != session_signal(op)
                    });
                let merged = prev.and_then(|(at, prev_head, prev_op)| {
                    let single = tail[bi].1.len() == 1 && tail[at.0].1.len() == 1;
                    let may_move = if session {
                        !head && !prev_head && !gating_chat.get(&op.id).is_some_and(|&c| c > at)
                    } else if op.kind == KIND_CHATS && chat_gates_notifications(prev_op) {
                        !last
                            .get(&(KIND_SESSIONS.to_string(), op.id.clone()))
                            .is_some_and(|&(s, _)| s > at)
                    } else {
                        true
                    };
                    (single && may_move)
                        .then(|| coalesce_ops(prev_op, op))
                        .flatten()
                        .map(|merged| (at, merged))
                });
                if let Some((at, merged)) = merged {
                    tail[at.0].1[at.1] = None;
                    tail[bi].1[oi] = Some(merged);
                    tail[bi].2 = true;
                    folded += 1;
                }
                let op = tail[bi].1[oi].as_ref().expect("op stays live");
                if op.kind == KIND_CHATS && chat_gates_notifications(op) {
                    gating_chat.insert(op.id.clone(), here);
                }
                last.insert(key, (here, head));
            }
        }
        if folded == 0 {
            self.pending
                .extend(tail.into_iter().map(|(batch, ops, _)| PendingBatch {
                    batch,
                    ops: ops.into_iter().flatten().collect(),
                    in_flight: false,
                }));
            return 0;
        }
        for (batch, ops, gained) in tail {
            let ops: Vec<RowOp> = ops.into_iter().flatten().collect();
            if ops.is_empty() {
                continue;
            }
            let batch = if gained {
                format!("b-{}", self.next_hlc())
            } else {
                batch
            };
            self.pending.push(PendingBatch {
                batch,
                ops,
                in_flight: false,
            });
        }
        // Merged ops replay to the same rows, but say so for every row the
        // tail held rather than rely on that.
        self.touch_ops(&tail_ops);
        self.generation += 1;
        folded
    }

    fn write(&mut self, kind: &str, id: &str, op: OpKind, set: BTreeMap<String, Value>) {
        // The local replica holds what this device reads: PLAINTEXT. Sealing
        // happens once, at the wire boundary (see `seal_ops_for_wire` and the
        // sync layer's push), so a user's own disk never depends on the group
        // key — a key that is rotated, lost, or held by a device this one
        // does not know about must not make the local history unreadable.
        let hlc = self.next_hlc();
        self.enqueue_ops(vec![RowOp {
            kind: kind.to_string(),
            id: id.to_string(),
            op,
            set: Some(set),
            hlc,
            clocks: None,
        }]);
    }

    /// Seal the private fields of ops about to go on the wire.
    ///
    /// The local replica is plaintext; the relay and the peers must only ever
    /// see sealed values for user content. This is the one place that runs
    /// the codec on the way OUT — the local row, the local snapshot, and the
    /// local read are all plaintext.
    ///
    /// A field this device cannot seal is left OUT, not sent as a null: a
    /// null is a write, it would take the field's clock with it, and it would
    /// overwrite the good value another device wrote. The room keeps what it
    /// had, and the local copy keeps the truth.
    pub fn seal_ops_for_wire(&self, ops: &[RowOp]) -> Vec<RowOp> {
        let mut out = Vec::with_capacity(ops.len());
        for op in ops {
            let mut sealed = op.clone();
            if let Some(set) = sealed.set.as_mut() {
                set.retain(|field, value| {
                    if !private_field(&op.kind, field) {
                        return true;
                    }
                    // Already sealed (a row this device could not open, a
                    // migrated workspace): it goes as it is.
                    if is_sealed_value(value) {
                        return true;
                    }
                    if !self.codec.can_seal() {
                        tracing::warn!(
                            kind = %op.kind,
                            id = %op.id,
                            field = %field,
                            "registry: a private field is left out of this push; no group key"
                        );
                        return false;
                    }
                    *value = self.codec.seal(field, value);
                    true
                });
                if set.is_empty() {
                    // Nothing left to say: an empty op would only put an
                    // empty row in the room.
                    continue;
                }
            }
            out.push(sealed);
        }
        out
    }

    /// An `update` carrying only the fields whose value differs from what
    /// the row already shows (overlay included), and nothing when none do.
    /// Every write the room applies costs it a stored row and a broadcast to
    /// every device, and host stamps (harness session, branch, source
    /// context) repeat on every turn while rarely changing. A missing field
    /// equals `null`. `same` decides equality per field.
    fn update_changed(
        &mut self,
        kind: &str,
        id: &str,
        set: BTreeMap<String, Value>,
        same: impl Fn(&str, &Value, &Value) -> bool,
    ) {
        let current = self.overlay_row(kind, id);
        let set: BTreeMap<String, Value> = set
            .into_iter()
            .filter(|(key, value)| {
                let stored = current
                    .as_ref()
                    .and_then(|row| row.fields.get(key))
                    .unwrap_or(&Value::Null);
                // Stored values are sealed; compare against the plaintext the
                // seal represents, or every write would look like a change.
                let clock = current
                    .as_ref()
                    .and_then(|row| row.clocks.get(key))
                    .map(String::as_str)
                    .unwrap_or("");
                let now = self.private_value(kind, id, key, stored, clock);
                !same(key, &now, value)
            })
            .collect();
        if !set.is_empty() {
            self.write(kind, id, OpKind::Update, set);
        }
    }

    fn delete_row_ops(&mut self, keys: &[(&str, &str)]) {
        let hlc = self.next_hlc();
        let ops = keys
            .iter()
            .map(|(kind, id)| RowOp {
                kind: (*kind).to_string(),
                id: (*id).to_string(),
                op: OpKind::Delete,
                set: None,
                hlc: hlc.clone(),
                clocks: None,
            })
            .collect();
        self.enqueue_ops(ops);
    }

    // ── overlay reads ───────────────────────────────────────────────────────

    fn pending_ops(&self) -> impl Iterator<Item = &RowOp> {
        // The held writes (see [`Self::held`]) are local writes too: they are
        // waiting for the key, not missing. The local replica shows them.
        self.pending
            .iter()
            .flat_map(|b| &b.ops)
            .chain(self.held.iter())
    }

    /// The row with pending ops applied, tombstones included.
    fn overlay_row_or_tombstone(&self, kind: &str, id: &str) -> Option<RegistryRow> {
        replay_row(
            self.authoritative.get(kind).and_then(|m| m.get(id)),
            self.pending_ops()
                .filter(|op| op.kind == kind && op.id == id),
        )
    }

    /// The row as this device should display it: authoritative + pending ops.
    fn overlay_row(&self, kind: &str, id: &str) -> Option<RegistryRow> {
        overlay(
            self.authoritative.get(kind).and_then(|m| m.get(id)),
            self.pending_ops()
                .filter(|op| op.kind == kind && op.id == id),
        )
    }

    /// All live rows of `kind`, overlay applied. Pending ops are grouped by
    /// row in one pass — rescanning the queue per row made every read
    /// O(rows × pending).
    fn overlay_rows(&self, kind: &str) -> Vec<RegistryRow> {
        let authoritative = self.authoritative.get(kind);
        let mut ids: Vec<&str> = authoritative
            .map(|m| m.keys().map(String::as_str).collect())
            .unwrap_or_default();
        let mut ops: HashMap<&str, Vec<&RowOp>> = HashMap::new();
        for op in self.pending_ops().filter(|op| op.kind == kind) {
            let row_ops = ops.entry(op.id.as_str()).or_default();
            if row_ops.is_empty() && !authoritative.is_some_and(|m| m.contains_key(&op.id)) {
                ids.push(&op.id);
            }
            row_ops.push(op);
        }
        ids.into_iter()
            .filter_map(|id| {
                overlay(
                    authoritative.and_then(|m| m.get(id)),
                    ops.get(id).into_iter().flatten().copied(),
                )
            })
            .collect()
    }

    /// One row's typed value (`None` when it doesn't parse: skipped, as a
    /// malformed row always was).
    fn parse_row<R: serde::de::DeserializeOwned, T>(
        &self,
        kind: &str,
        row: &RegistryRow,
        convert: fn(R) -> T,
    ) -> Option<T> {
        self.rows_parsed
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let value = self.row_value(kind, row);
        match serde_json::from_value::<R>(value) {
            Ok(parsed) => Some(convert(parsed)),
            Err(err) => {
                tracing::warn!(kind, row = %row.id, error = %err, "skipping malformed registry row");
                None
            }
        }
    }

    /// A row as the typed reads see it: user-content fields opened.
    fn row_value(&self, kind: &str, row: &RegistryRow) -> Value {
        let mut fields = row.fields.clone();
        for (field, value) in fields.iter_mut() {
            if private_field(kind, field) {
                let clock = row.clocks.get(field).map(String::as_str).unwrap_or("");
                *value = self.private_value(kind, &row.id, field, value, clock);
            }
        }
        Value::Object(fields.into_iter().collect())
    }

    /// Every live row of `kind` as `T`, in no particular order. Only rows
    /// whose overlay changed since the previous read of this list are parsed
    /// again (`row_cache`); the first read, and one after a full replace,
    /// parse them all.
    fn read_cached<R, T>(&self, kind: &str, convert: fn(R) -> T) -> Vec<T>
    where
        R: serde::de::DeserializeOwned + 'static,
        T: Clone + Send + std::fmt::Debug + 'static,
    {
        let values = self
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .read(
                kind,
                std::any::TypeId::of::<(R, T)>(),
                || {
                    self.overlay_rows(kind)
                        .iter()
                        .filter_map(|row| {
                            self.parse_row(kind, row, convert).map(|v| (row.id.clone(), v))
                        })
                        .collect()
                },
                |id| {
                    self.overlay_row(kind, id)
                        .and_then(|row| self.parse_row(kind, &row, convert))
                },
            );
        // Tests check the cache against a full read, so a mutation that
        // forgot to say which rows it touched fails loudly.
        #[cfg(test)]
        {
            let mut fresh: Vec<String> = self
                .overlay_rows(kind)
                .iter()
                .filter_map(|row| {
                    // The same read path the cache uses: private fields
                    // opened (or mirrored), so both sides see one value.
                    let value = self.row_value(kind, row);
                    serde_json::from_value::<R>(value)
                        .ok()
                        .map(|parsed| format!("{:?}", convert(parsed)))
                })
                .collect();
            let mut cached: Vec<String> = values.iter().map(|v| format!("{v:?}")).collect();
            fresh.sort();
            cached.sort();
            assert!(
                fresh == cached,
                "registry read cache for {kind} is stale: a mutation didn't record its rows"
            );
        }
        values
    }

    fn row_exists(&self, kind: &str, id: &str) -> bool {
        self.overlay_row(kind, id).is_some()
    }

    // ── typed API (the WorkspaceDoc surface) ────────────────────────────────

    /// Upsert a full device row (writer discipline: callers pass their OWN device).
    pub fn upsert_device(&mut self, device: &Device) -> Result<(), DocError> {
        let set = fields([
            ("id", json!(device.id)),
            ("name", json!(device.name)),
            ("platform", json!(device.platform)),
            ("lastSeenAt", opt_ms(device.last_seen_at)),
            ("createdAt", opt_ms(device.created_at)),
            ("version", opt_str(device.version.as_deref())),
            (
                "cursorSdkVersion",
                opt_str(device.cursor_sdk_version.as_deref()),
            ),
            ("cursorSdkEngineVersion", opt_str(device.version.as_deref())),
            ("capabilities", json!(device.capabilities)),
        ]);
        self.write(KIND_DEVICES, &device.id.clone(), OpKind::Upsert, set);
        Ok(())
    }

    /// LWW rename (settings UI; any device may write). `false` when no such row.
    pub fn rename_device(&mut self, device_id: &str, name: &str) -> Result<bool, DocError> {
        if !self.row_exists(KIND_DEVICES, device_id) {
            return Ok(false);
        }
        self.write(
            KIND_DEVICES,
            device_id,
            OpKind::Update,
            fields([("name", json!(name))]),
        );
        Ok(true)
    }

    /// A device removed from the account (Settings → Devices, from any other
    /// device): its row tombstoned, as the edge retires a deleted Cloud
    /// session's machine. Nothing lists or dials it after (`device_deleted`);
    /// its chats and spaces keep their rows. The device's own engine revives
    /// the row at its next boot (`upsert_device` is a newer write), so a
    /// computer still signed in comes back the next time Nia opens on it.
    /// `false` when no such row (already gone, or never heard of).
    pub fn delete_device(&mut self, device_id: &str) -> Result<bool, DocError> {
        if !self.row_exists(KIND_DEVICES, device_id) {
            return Ok(false);
        }
        self.delete_row_ops(&[(KIND_DEVICES, device_id)]);
        Ok(true)
    }

    /// Stamp `lastSeenAt` on an existing device row (boot/shutdown only —
    /// periodic liveness rides presence frames, never rows).
    pub fn set_device_last_seen(
        &mut self,
        device_id: &str,
        at: DateTime<Utc>,
    ) -> Result<bool, DocError> {
        if !self.row_exists(KIND_DEVICES, device_id) {
            return Ok(false);
        }
        self.write(
            KIND_DEVICES,
            device_id,
            OpKind::Update,
            fields([("lastSeenAt", json!(at.timestamp_millis()))]),
        );
        Ok(true)
    }

    /// Whether `id`'s device row was deleted — a tombstone, not merely an
    /// unknown id (a Cloud session's machine leaves with its sandbox). A
    /// device that comes back revives its row with a newer write.
    pub fn device_deleted(&self, id: &str) -> bool {
        self.overlay_row_or_tombstone(KIND_DEVICES, id)
            .is_some_and(|r| r.deleted)
    }

    /// Whether `chat_id`'s row was deleted — a tombstone, not merely a chat
    /// whose row hasn't arrived yet. Nothing brings a deleted chat back.
    pub fn chat_deleted(&self, chat_id: &str) -> bool {
        self.overlay_row_or_tombstone(KIND_CHATS, chat_id)
            .is_some_and(|r| r.deleted)
    }

    pub fn read_devices(&self) -> Result<Vec<Device>, DocError> {
        let mut devices: Vec<Device> = self
            .read_cached::<crate::workspace::RawDevice, Device>(KIND_DEVICES, Device::from);
        devices.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(devices)
    }

    // ── spaces ──────────────────────────────────────────────────────────────

    pub fn upsert_space(&mut self, space: &Space) -> Result<(), DocError> {
        let set = fields([
            ("id", json!(space.id)),
            ("deviceId", json!(space.device_id)),
            ("path", json!(space.path)),
            ("name", opt_str(space.name.as_deref())),
            ("gitDetected", json!(space.git_detected)),
            ("gitCheckedAt", opt_ms(space.git_checked_at)),
            ("checkoutId", opt_str(space.checkout_id.as_deref())),
            ("repositoryId", opt_str(space.repository_id.as_deref())),
            ("githubRepo", opt_str(space.github_repo.as_deref())),
            ("createdAt", json!(space.created_at.timestamp_millis())),
        ]);
        // (Its icon only when it has one: an upsert never clears a picture
        // set meanwhile from another device.)
        let mut set = set;
        if let Some(icon) = &space.icon {
            set.insert("icon".into(), json!(icon));
        }
        self.write(KIND_SPACES, &space.id.clone(), OpKind::Upsert, set);
        Ok(())
    }

    /// A Space as it reads: its repository's name and icon over its own
    /// (`repository_looks`). Sets of those two go through `rename_space` and
    /// `set_space_icon`; never write a value read here back with `upsert_space`.
    pub fn space(&self, space_id: &str) -> Result<Option<Space>, DocError> {
        Ok(self.space_with_look(space_id))
    }

    pub fn read_spaces(&self) -> Result<Vec<Space>, DocError> {
        Ok(self.spaces_with_looks())
    }

    /// LWW display-name set from any device, for every copy of its repository;
    /// `None` clears back to the derived name (basename of path). `false` when
    /// no such row.
    pub fn rename_space(&mut self, space_id: &str, name: Option<&str>) -> Result<bool, DocError> {
        Ok(self.write_look_field(space_id, "name", opt_str(name)))
    }

    /// LWW picture set from any device, for every copy of its repository, whole
    /// (emoji, image and hue in one field); `None` clears back to the default
    /// tile. `false` when no row.
    pub fn set_space_icon(&mut self, space_id: &str, icon: Option<&nia_proto::SpaceIcon>) -> Result<bool, DocError> {
        let value = icon.map_or(Value::Null, |icon| json!(icon));
        Ok(self.write_look_field(space_id, "icon", value))
    }

    /// Owner-stamped git presence for the space folder (ownership is asserted
    /// by the engine layer, this is mechanism only).
    pub fn set_space_git(
        &mut self,
        space_id: &str,
        detected: bool,
        checkout_id: Option<&str>,
        repository_id: Option<&str>,
        github_repo: Option<&str>,
        checked_at: DateTime<Utc>,
    ) -> Result<bool, DocError> {
        if !self.row_exists(KIND_SPACES, space_id) {
            return Ok(false);
        }
        self.write(
            KIND_SPACES,
            space_id,
            OpKind::Update,
            fields([
                ("gitDetected", json!(detected)),
                ("checkoutId", opt_str(checkout_id)),
                ("repositoryId", opt_str(repository_id)),
                ("githubRepo", opt_str(github_repo)),
                ("gitCheckedAt", json!(checked_at.timestamp_millis())),
            ]),
        );
        Ok(true)
    }

    /// Hard-delete a space and cascade to its chats: one batch tombstones the
    /// space row and every chat/session row whose `spaceId` matches — the
    /// server applies the batch atomically. Returns the removed chat ids so
    /// the engine can drop local state.
    ///
    /// A project the registry holds twice goes in one act: every row that
    /// reads as this one (`copy_space_ids`) is tombstoned too, or deleting the
    /// visible project just promotes its copy and the project comes back.
    pub fn delete_space(&mut self, space_id: &str) -> Result<DeletedSpace, DocError> {
        let copies = self.copy_space_ids();
        let standing = copies.get(space_id).cloned().unwrap_or_else(|| space_id.to_owned());
        let mut space_ids = vec![standing.clone()];
        space_ids.extend(
            copies
                .iter()
                .filter(|(_, kept)| *kept == &standing)
                .map(|(copy, _)| copy.clone()),
        );
        let existed = space_ids.iter().any(|id| self.row_exists(KIND_SPACES, id));
        let chat_ids: Vec<String> = self
            .read_chats()?
            .into_iter()
            .filter(|c| c.space_id.as_deref() == Some(standing.as_str()))
            .map(|c| c.id)
            .collect();
        let mut keys: Vec<(&str, &str)> = Vec::with_capacity(chat_ids.len() * 2 + space_ids.len());
        for chat_id in &chat_ids {
            keys.push((KIND_CHATS, chat_id));
            keys.push((KIND_SESSIONS, chat_id));
        }
        for id in &space_ids {
            keys.push((KIND_SPACES, id));
        }
        self.delete_row_ops(&keys);
        Ok(DeletedSpace { existed, chat_ids })
    }

    // ── chats ───────────────────────────────────────────────────────────────

    pub fn upsert_chat(&mut self, chat: &Chat) -> Result<(), DocError> {
        let config = match &chat.config {
            Some(config) => serde_json::to_value(config)?,
            None => Value::Null,
        };
        let set = fields([
            ("id", json!(chat.id)),
            ("deviceId", json!(chat.device_id)),
            ("title", opt_str(chat.title.as_deref())),
            ("archived", json!(chat.archived)),
            ("cwd", opt_str(chat.cwd.as_deref())),
            ("branch", opt_str(chat.branch.as_deref())),
            ("checkoutId", opt_str(chat.checkout_id.as_deref())),
            (
                "sourceContext",
                chat.source_context
                    .as_ref()
                    .map(serde_json::to_value)
                    .transpose()?
                    .unwrap_or(Value::Null),
            ),
            ("config", config),
            (
                "lastMessagePreview",
                opt_str(chat.last_message_preview.as_deref()),
            ),
            ("lastMessageAt", opt_ms(chat.last_message_at)),
            ("createdAt", json!(chat.created_at.timestamp_millis())),
            (
                "harnessSessionId",
                opt_str(chat.harness_session_id.as_deref()),
            ),
            (
                "harnessSessionCwd",
                opt_str(chat.harness_session_cwd.as_deref()),
            ),
            (
                "harnessSessionHarness",
                opt_str(chat.harness_session_harness.as_deref()),
            ),
            ("spaceId", opt_str(chat.space_id.as_deref())),
            ("parentChatId", opt_str(chat.parent_chat_id.as_deref())),
            ("lastSeenAt", opt_ms(chat.last_seen_at)),
            (
                "roomGen",
                chat.room_gen.map(|g| json!(g)).unwrap_or(Value::Null),
            ),
            ("parentChatId", opt_str(chat.parent_chat_id.as_deref())),
            ("childKind", opt_str(chat.child_kind.map(nia_proto::ChildKind::as_str))),
            ("botId", opt_str(chat.bot_id.as_deref())),
        ]);
        self.write(KIND_CHATS, &chat.id.clone(), OpKind::Upsert, set);
        Ok(())
    }

    /// Claim-on-first-command row: ONLY the fields the claim actually knows
    /// (identity, cwd, space). Absent fields carry no clocked write, so the
    /// real `createChat` upsert — racing behind on the registry channel with
    /// older clocks — still lands its `config`/`title` under per-field LWW
    /// instead of losing them to `Null` deletes.
    pub fn claim_chat(
        &mut self,
        chat_id: &str,
        cwd: Option<&str>,
        space_id: Option<&str>,
        created_at: DateTime<Utc>,
    ) {
        let mut set = fields([
            ("id", json!(chat_id)),
            ("deviceId", json!(self.device_id())),
            ("createdAt", json!(created_at.timestamp_millis())),
        ]);
        if let Some(cwd) = cwd {
            set.insert("cwd".into(), json!(cwd));
        }
        if let Some(space_id) = space_id {
            set.insert("spaceId".into(), json!(space_id));
        }
        self.write(KIND_CHATS, chat_id, OpKind::Upsert, set);
    }

    /// Synced seen marker (LWW) with a monotonic guard: no write when the
    /// stored stamp is already >= `at`.
    pub fn set_chat_seen(&mut self, chat_id: &str, at: DateTime<Utc>) -> Result<bool, DocError> {
        let Some(row) = self.overlay_row(KIND_CHATS, chat_id) else {
            return Ok(false);
        };
        let current = row.fields.get("lastSeenAt").and_then(Value::as_i64);
        if current.is_some_and(|ms| ms >= at.timestamp_millis()) {
            return Ok(true);
        }
        self.write(
            KIND_CHATS,
            chat_id,
            OpKind::Update,
            fields([("lastSeenAt", json!(at.timestamp_millis()))]),
        );
        Ok(true)
    }

    /// A chat put to sleep until `until` (`None`: woken, its sleep cleared).
    /// Each field is its own last write, so a sleep set on one device and an
    /// early wake on another both land. `false` when no such row.
    pub fn set_chat_sleep(
        &mut self,
        chat_id: &str,
        until: Option<DateTime<Utc>>,
        at: DateTime<Utc>,
    ) -> Result<bool, DocError> {
        if !self.row_exists(KIND_CHATS, chat_id) {
            return Ok(false);
        }
        self.write(
            KIND_CHATS,
            chat_id,
            OpKind::Update,
            fields([
                ("sleepUntil", json!(until.map(|t| t.timestamp_millis()))),
                ("sleptAt", json!(until.map(|_| at.timestamp_millis()))),
                ("sleepWokeAt", Value::Null),
            ]),
        );
        Ok(true)
    }

    /// A sleeping chat woken early by its host (it asked for the person, or
    /// failed): stamped once, so the first wake is the one shown. `false`
    /// when it isn't asleep (no row, no sleep, its time passed, or woken
    /// already).
    pub fn wake_chat(&mut self, chat_id: &str, at: DateTime<Utc>) -> Result<bool, DocError> {
        let Some(sleep) = self.chat(chat_id)?.and_then(|c| c.sleep) else {
            return Ok(false);
        };
        if sleep.woke_at.is_some() || sleep.until <= at {
            return Ok(false);
        }
        self.write(
            KIND_CHATS,
            chat_id,
            OpKind::Update,
            fields([("sleepWokeAt", json!(at.timestamp_millis()))]),
        );
        Ok(true)
    }

    pub fn chat(&self, chat_id: &str) -> Result<Option<Chat>, DocError> {
        let chat = self.overlay_row(KIND_CHATS, chat_id).and_then(|row| {
            serde_json::from_value::<crate::workspace::RawChat>(self.row_value(KIND_CHATS, &row))
                .ok()
        });
        Ok(chat.map(|raw| {
            let mut chat = Chat::from(raw);
            self.file_under(&mut chat);
            chat
        }))
    }

    /// File a chat under a Space after the fact: the host claimed it for a run
    /// that outran the registry, so its project could only be resolved once the
    /// room had applied (the row had no `spaceId` until now).
    pub fn set_chat_space(&mut self, chat_id: &str, space_id: &str) -> bool {
        if !self.row_exists(KIND_CHATS, chat_id) {
            return false;
        }
        self.write(
            KIND_CHATS,
            chat_id,
            OpKind::Update,
            fields([("spaceId", json!(space_id))]),
        );
        true
    }

    /// Whether `chat_id`'s row has recorded its parent: `createChat` writes
    /// `parentChatId` either way (a null for none), a claimed row
    /// ([`Self::claim_chat`]) doesn't.
    pub fn chat_parent_recorded(&self, chat_id: &str) -> bool {
        self.overlay_row(KIND_CHATS, chat_id)
            .is_some_and(|row| row.clocks.contains_key("parentChatId"))
    }

    pub fn read_chats(&self) -> Result<Vec<Chat>, DocError> {
        let mut chats: Vec<Chat> = self
            .read_cached::<crate::workspace::RawChat, Chat>(KIND_CHATS, Chat::from);
        let copies = self.copy_space_ids();
        if !copies.is_empty() {
            for chat in &mut chats {
                repository_looks::file_under(&copies, chat);
            }
        }
        chats.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(chats)
    }

    pub fn rename_chat(&mut self, chat_id: &str, title: &str) -> Result<bool, DocError> {
        if !self.row_exists(KIND_CHATS, chat_id) {
            return Ok(false);
        }
        self.write(
            KIND_CHATS,
            chat_id,
            OpKind::Update,
            fields([("title", json!(title))]),
        );
        Ok(true)
    }

    /// Mark (or clear) the Bot whose home chat this is. LWW per field, so a
    /// device that sees the chat later learns it is a Bot's even if the Bot
    /// row itself never reaches it.
    pub fn set_chat_bot(&mut self, chat_id: &str, bot_id: Option<&str>) -> Result<bool, DocError> {
        if !self.row_exists(KIND_CHATS, chat_id) {
            return Ok(false);
        }
        self.write(
            KIND_CHATS,
            chat_id,
            OpKind::Update,
            fields([("botId", opt_str(bot_id))]),
        );
        Ok(true)
    }

    pub fn set_chat_archived(&mut self, chat_id: &str, archived: bool) -> Result<bool, DocError> {
        if !self.row_exists(KIND_CHATS, chat_id) {
            return Ok(false);
        }
        self.write(
            KIND_CHATS,
            chat_id,
            OpKind::Update,
            fields([("archived", json!(archived))]),
        );
        Ok(true)
    }

    /// The chat's activity times, and nothing else on its row.
    pub fn set_chat_activity(
        &mut self,
        chat_id: &str,
        last_message_at: Option<i64>,
        created_at: Option<i64>,
    ) -> Result<bool, DocError> {
        if !self.row_exists(KIND_CHATS, chat_id) {
            return Ok(false);
        }
        let mut set = BTreeMap::new();
        if let Some(ms) = last_message_at {
            set.insert("lastMessageAt".to_string(), json!(ms));
        }
        if let Some(ms) = created_at {
            set.insert("createdAt".to_string(), json!(ms));
        }
        if !set.is_empty() {
            self.write(KIND_CHATS, chat_id, OpKind::Update, set);
        }
        Ok(true)
    }

    /// Re-home a chat, and nothing else on its row.
    pub fn set_chat_host(&mut self, chat_id: &str, device_id: &str) -> Result<bool, DocError> {
        if !self.row_exists(KIND_CHATS, chat_id) {
            return Ok(false);
        }
        self.write(
            KIND_CHATS,
            chat_id,
            OpKind::Update,
            fields([("deviceId", json!(device_id))]),
        );
        Ok(true)
    }

    /// Flip the chat's sync room generation (docs/chat2-sync.md M2). The
    /// host calls this in the same breath as seeding the chat2 checkpoint;
    /// LWW per-field like every registry write, so the flip is per-chat and
    /// instantly revertible by writing 1 back.
    pub fn set_chat_room_gen(&mut self, chat_id: &str, room_gen: u32) -> Result<bool, DocError> {
        if !self.row_exists(KIND_CHATS, chat_id) {
            return Ok(false);
        }
        self.update_changed(
            KIND_CHATS,
            chat_id,
            fields([("roomGen", json!(room_gen))]),
            same_value,
        );
        Ok(true)
    }

    pub fn set_chat_branch(&mut self, chat_id: &str, branch: &str) -> Result<bool, DocError> {
        if !self.row_exists(KIND_CHATS, chat_id) {
            return Ok(false);
        }
        self.update_changed(
            KIND_CHATS,
            chat_id,
            fields([("branch", json!(branch))]),
            same_value,
        );
        Ok(true)
    }

    pub fn set_chat_source_context(
        &mut self,
        chat_id: &str,
        context: &nia_proto::ConversationSourceContext,
    ) -> Result<bool, DocError> {
        if !self.row_exists(KIND_CHATS, chat_id) {
            return Ok(false);
        }
        // Captured before every fresh dispatch: unchanged unless the
        // checkout moved. `observedAt` alone moving is not a change (nothing
        // reads it back).
        self.update_changed(
            KIND_CHATS,
            chat_id,
            fields([
                ("sourceContext", serde_json::to_value(context)?),
                ("branch", json!(context.branch)),
                ("checkoutId", json!(context.checkout_id)),
            ]),
            |key, now, next| {
                if key != "sourceContext" {
                    return now == next;
                }
                let observed = |value: &Value| {
                    let mut value = value.clone();
                    if let Some(map) = value.as_object_mut() {
                        map.remove("observedAt");
                    }
                    value
                };
                observed(now) == observed(next)
            },
        );
        Ok(true)
    }

    /// Retarget the chat onto another folder — the mid-session "switch to an
    /// existing worktree" move. Harness resume is cwd-scoped, so the next run
    /// in the new folder starts a fresh harness conversation by design.
    pub fn set_chat_cwd(&mut self, chat_id: &str, cwd: &str) -> Result<bool, DocError> {
        if !self.row_exists(KIND_CHATS, chat_id) {
            return Ok(false);
        }
        self.update_changed(KIND_CHATS, chat_id, fields([("cwd", json!(cwd))]), same_value);
        Ok(true)
    }

    pub fn set_chat_checkout(
        &mut self,
        chat_id: &str,
        checkout_id: &str,
    ) -> Result<bool, DocError> {
        if !self.row_exists(KIND_CHATS, chat_id) {
            return Ok(false);
        }
        self.update_changed(
            KIND_CHATS,
            chat_id,
            fields([("checkoutId", json!(checkout_id))]),
            same_value,
        );
        Ok(true)
    }

    pub fn set_chat_config(
        &mut self,
        chat_id: &str,
        config: &ChatConfig,
    ) -> Result<bool, DocError> {
        if !self.row_exists(KIND_CHATS, chat_id) {
            return Ok(false);
        }
        let value = serde_json::to_value(config)?;
        self.write(
            KIND_CHATS,
            chat_id,
            OpKind::Update,
            fields([("config", value)]),
        );
        Ok(true)
    }

    /// Host-side resume continuity. An empty `session_id` is the explicit
    /// "do not resume" tombstone written after a harness rejects a resume.
    pub fn set_chat_harness_session(
        &mut self,
        chat_id: &str,
        session_id: &str,
        cwd: &str,
        harness: Option<&str>,
    ) -> Result<bool, DocError> {
        if !self.row_exists(KIND_CHATS, chat_id) {
            return Ok(false);
        }
        // Stamped at every SessionStarted and Done, while one session
        // usually spans many turns.
        self.update_changed(
            KIND_CHATS,
            chat_id,
            fields([
                ("harnessSessionId", json!(session_id)),
                ("harnessSessionCwd", json!(cwd)),
                ("harnessSessionHarness", opt_str(harness)),
            ]),
            same_value,
        );
        Ok(true)
    }

    /// Host-side sidebar freshness: preview + timestamp of the latest message.
    pub fn set_chat_last_message(
        &mut self,
        chat_id: &str,
        preview: &str,
        at: DateTime<Utc>,
    ) -> Result<bool, DocError> {
        if !self.row_exists(KIND_CHATS, chat_id) {
            return Ok(false);
        }
        self.write(
            KIND_CHATS,
            chat_id,
            OpKind::Update,
            fields([
                ("lastMessagePreview", json!(preview)),
                ("lastMessageAt", json!(at.timestamp_millis())),
            ]),
        );
        Ok(true)
    }

    /// Tombstone: delete the chat row (and its session-status row). The
    /// per-chat session doc remains — this removes the index entry only.
    pub fn delete_chat(&mut self, chat_id: &str) -> Result<bool, DocError> {
        let existed = self.row_exists(KIND_CHATS, chat_id);
        self.delete_row_ops(&[(KIND_CHATS, chat_id), (KIND_SESSIONS, chat_id)]);
        Ok(existed)
    }

    // ── sessions ────────────────────────────────────────────────────────────

    /// Upsert a session-status row (writer discipline: each device writes only
    /// its own runs' rows). Staleness is checked client-side via `updatedAt`.
    pub fn upsert_session(&mut self, session: &Session) -> Result<(), DocError> {
        let set = fields([
            ("chatId", json!(session.chat_id)),
            ("deviceId", json!(session.device_id)),
            ("status", serde_json::to_value(session.status)?),
            ("lastCompletedTurn", json!(session.last_completed_turn)),
            ("lastTurnOutcome", json!(session.last_turn_outcome)),
            (
                "terminalActivity",
                serde_json::to_value(&session.terminal_activity)?,
            ),
            ("startedAt", opt_ms(session.started_at)),
            ("updatedAt", json!(session.updated_at.timestamp_millis())),
            ("runningSubagents", json!(session.running_subagents)),
            (
                "backgroundTasks",
                serde_json::to_value(&session.background_tasks)?,
            ),
            ("waiting", serde_json::to_value(&session.waiting)?),
            ("blockedOnWait", json!(session.blocked_on_wait)),
        ]);
        self.write(KIND_SESSIONS, &session.chat_id.clone(), OpKind::Upsert, set);
        Ok(())
    }

    pub fn read_sessions(&self) -> Result<Vec<Session>, DocError> {
        let mut sessions: Vec<Session> = self
            .read_cached::<crate::workspace::RawSession, Session>(KIND_SESSIONS, Session::from);
        sessions.sort_by(|a, b| a.chat_id.cmp(&b.chat_id));
        Ok(sessions)
    }

    // ── whole-doc read ──────────────────────────────────────────────────────

    pub fn sidebar_preferences(&self) -> Option<SidebarPreferences> {
        self.sidebar_pins_initialized().then(|| SidebarPreferences {
            sections: self.sidebar_sections(),
            pinned_session_ids: self
                .ordered_sidebar_pins()
                .into_iter()
                .map(|(id, _)| id)
                .collect(),
        })
    }

    /// Initialize readiness and clean deleted pins from one authoritative snapshot.
    pub fn reconcile_sidebar_pins(&mut self, authoritative: bool) -> Result<bool, DocError> {
        if !authoritative {
            return Ok(false);
        }
        let chats = self.read_chats()?;
        self.reconcile_sidebar_pins_with(authoritative, chats.iter().map(|c| c.id.as_str()))
    }

    /// [`Self::reconcile_sidebar_pins`] with the chats already read from
    /// this doc (`read_chats`, under the same lock): a publish reads them
    /// for its lists anyway, and each read decodes every chat row.
    pub fn reconcile_sidebar_pins_with<'a>(
        &mut self,
        authoritative: bool,
        chat_ids: impl Iterator<Item = &'a str>,
    ) -> Result<bool, DocError> {
        if !authoritative {
            return Ok(false);
        }
        let initialized = self.sidebar_pins_initialized();
        self.initialize_sidebar_pins();
        let known: std::collections::HashSet<String> = chat_ids.map(str::to_owned).collect();
        let removed: Vec<_> = self
            .ordered_sidebar_pins()
            .into_iter()
            .filter(|(id, _)| !known.contains(id))
            .collect();
        for (id, _) in &removed {
            self.change_sidebar_pin(&nia_proto::SidebarPinChange::Unpin {
                session_id: id.clone(),
            })?;
        }
        Ok(!initialized || !removed.is_empty())
    }

    pub fn read_all(&self) -> Result<WorkspaceState, DocError> {
        Ok(WorkspaceState {
            devices: self.read_devices()?,
            spaces: self.read_spaces()?,
            chats: self.read_chats()?,
            sessions: self.read_sessions()?,
        })
    }

    // ── migration ───────────────────────────────────────────────────────────

    /// Seed from the legacy Loro workspace doc's materialized state (first
    /// boot after the update). Every row becomes a pending upsert whose HLC
    /// derives from the row's own newest timestamp — historical, so any
    /// genuinely newer live write beats the migrated value; identical across
    /// devices, so N devices seeding the same converged doc is idempotent
    /// (equal values, deterministic device tie-break).
    pub fn seed_from_workspace(&mut self, state: &WorkspaceState) -> Result<usize, DocError> {
        let mut ops: Vec<RowOp> = Vec::new();
        let mut seed = |kind: &str, id: &str, ms: i64, set: BTreeMap<String, Value>| {
            ops.push(RowOp {
                kind: kind.to_string(),
                id: id.to_string(),
                op: OpKind::Upsert,
                set: Some(set),
                hlc: encode_hlc(ms.max(1), 0, "migration"),
                clocks: None,
            });
        };
        for device in &state.devices {
            let ms = newest(&[device.last_seen_at, device.created_at]);
            seed(
                KIND_DEVICES,
                &device.id,
                ms,
                fields([
                    ("id", json!(device.id)),
                    ("name", json!(device.name)),
                    ("platform", json!(device.platform)),
                    ("lastSeenAt", opt_ms(device.last_seen_at)),
                    ("createdAt", opt_ms(device.created_at)),
                    ("version", opt_str(device.version.as_deref())),
                    (
                        "cursorSdkVersion",
                        opt_str(device.cursor_sdk_version.as_deref()),
                    ),
                    ("cursorSdkEngineVersion", opt_str(device.version.as_deref())),
                    ("capabilities", json!(device.capabilities)),
                ]),
            );
        }
        for space in &state.spaces {
            let ms = newest(&[space.git_checked_at, Some(space.created_at)]);
            seed(
                KIND_SPACES,
                &space.id,
                ms,
                fields([
                    ("id", json!(space.id)),
                    ("deviceId", json!(space.device_id)),
                    ("path", json!(space.path)),
                    ("name", opt_str(space.name.as_deref())),
                    ("gitDetected", json!(space.git_detected)),
                    ("gitCheckedAt", opt_ms(space.git_checked_at)),
                    ("checkoutId", opt_str(space.checkout_id.as_deref())),
                    ("repositoryId", opt_str(space.repository_id.as_deref())),
                    ("githubRepo", opt_str(space.github_repo.as_deref())),
                    ("createdAt", json!(space.created_at.timestamp_millis())),
                ]),
            );
        }
        for chat in &state.chats {
            let ms = newest(&[
                chat.last_message_at,
                chat.last_seen_at,
                Some(chat.created_at),
            ]);
            let config = match &chat.config {
                Some(config) => serde_json::to_value(config)?,
                None => Value::Null,
            };
            seed(
                KIND_CHATS,
                &chat.id,
                ms,
                fields([
                    ("id", json!(chat.id)),
                    ("deviceId", json!(chat.device_id)),
                    ("title", opt_str(chat.title.as_deref())),
                    ("archived", json!(chat.archived)),
                    ("cwd", opt_str(chat.cwd.as_deref())),
                    ("branch", opt_str(chat.branch.as_deref())),
                    ("checkoutId", opt_str(chat.checkout_id.as_deref())),
                    ("config", config),
                    (
                        "lastMessagePreview",
                        opt_str(chat.last_message_preview.as_deref()),
                    ),
                    ("lastMessageAt", opt_ms(chat.last_message_at)),
                    ("createdAt", json!(chat.created_at.timestamp_millis())),
                    (
                        "harnessSessionId",
                        opt_str(chat.harness_session_id.as_deref()),
                    ),
                    (
                        "harnessSessionCwd",
                        opt_str(chat.harness_session_cwd.as_deref()),
                    ),
                    (
                        "harnessSessionHarness",
                        opt_str(chat.harness_session_harness.as_deref()),
                    ),
                    ("spaceId", opt_str(chat.space_id.as_deref())),
                    ("parentChatId", opt_str(chat.parent_chat_id.as_deref())),
                    ("lastSeenAt", opt_ms(chat.last_seen_at)),
                    ("parentChatId", opt_str(chat.parent_chat_id.as_deref())),
                    ("childKind", opt_str(chat.child_kind.map(nia_proto::ChildKind::as_str))),
                ]),
            );
        }
        for session in &state.sessions {
            let ms = newest(&[Some(session.updated_at), session.started_at]);
            seed(
                KIND_SESSIONS,
                &session.chat_id,
                ms,
                fields([
                    ("chatId", json!(session.chat_id)),
                    ("deviceId", json!(session.device_id)),
                    ("status", serde_json::to_value(session.status)?),
                    ("lastCompletedTurn", json!(session.last_completed_turn)),
                    ("lastTurnOutcome", json!(session.last_turn_outcome)),
                    (
                        "terminalActivity",
                        serde_json::to_value(&session.terminal_activity)?,
                    ),
                    ("startedAt", opt_ms(session.started_at)),
                    ("updatedAt", json!(session.updated_at.timestamp_millis())),
                    ("runningSubagents", json!(session.running_subagents)),
                ]),
            );
        }
        let count = ops.len();
        // Migrated rows carry the same user content as live ones, so they
        // leave this device sealed too — and their plaintext stays here, so
        // the migrated history is readable without the group key.
        for op in &mut ops {
            if let Some(set) = op.set.as_mut() {
                for (field, value) in set.iter_mut() {
                    if private_field(&op.kind, field) {
                        let sealed = self.codec.seal(field, value);
                        if !sealed.is_null() && sealed != *value {
                            self.remember_plain(
                                &op.kind,
                                &op.id,
                                field,
                                value.clone(),
                                &op.hlc,
                            );
                        }
                        *value = sealed;
                    }
                }
            }
        }
        // Chunk so a huge legacy workspace never exceeds the server's batch cap.
        for chunk in ops.chunks(400) {
            self.enqueue_ops(chunk.to_vec());
        }
        Ok(count)
    }
}

/// Replay `ops` (one row's, in queue order) over its authoritative state;
/// `None` when the result is missing or a tombstone.
fn overlay<'a>(
    base: Option<&RegistryRow>,
    ops: impl IntoIterator<Item = &'a RowOp>,
) -> Option<RegistryRow> {
    replay_row(base, ops).filter(|r| !r.deleted)
}

/// [`overlay`] keeping a tombstone (`None` only when the row is missing).
fn replay_row<'a>(
    base: Option<&RegistryRow>,
    ops: impl IntoIterator<Item = &'a RowOp>,
) -> Option<RegistryRow> {
    let mut row = base.cloned();
    for op in ops {
        let (next, _) = apply_op(row.as_ref(), op);
        if let Some(next) = next {
            row = Some(next);
        }
    }
    row
}

// ── field helpers ───────────────────────────────────────────────────────────

fn fields<const N: usize>(entries: [(&str, Value); N]) -> BTreeMap<String, Value> {
    entries
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect()
}

/// Plain JSON equality, for [`RegistryDoc::update_changed`].
fn same_value(_key: &str, now: &Value, next: &Value) -> bool {
    now == next
}

fn opt_str(value: Option<&str>) -> Value {
    match value {
        Some(v) => json!(v),
        None => Value::Null,
    }
}

fn opt_ms(value: Option<DateTime<Utc>>) -> Value {
    match value {
        Some(at) => json!(at.timestamp_millis()),
        None => Value::Null,
    }
}

fn newest(candidates: &[Option<DateTime<Utc>>]) -> i64 {
    candidates
        .iter()
        .flatten()
        .map(|at| at.timestamp_millis())
        .max()
        .unwrap_or(1)
}

// SessionStatus needs to serialize to the same strings the loro doc used
// ("idle"/"working"/…) — nia_proto's serde derives already use camelCase;
// the compile-time check lives in the tests below.

#[cfg(test)]
mod tests;
