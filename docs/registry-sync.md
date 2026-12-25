# Registry sync — the workspace index without a CRDT

**Status: shipped behind the `reg1/` room namespace; replaces the `ws4/` Loro workspace doc.**
The room is served by the self-hosted Node relay (`relay/src/registry-room.ts`);
the Durable Object / Workers edge mentioned below has been removed
(`docs/plans/2026-12-02-device-pairing.md`).

## Why

The workspace doc (sidebar index: devices, spaces, chats, session status) was a Loro CRDT
synced through a Durable Object. Three incidents in one week (2026-07-30, 2026-08-04,
2026-08-05) traced to the same root: the CRDT keeps *history*, and the DO must replay or
re-export that history in wasm under a CPU limit. Loro's full-snapshot export deterministically
RangeErrors on workerd for this doc (works locally), so the room could not self-compact — the
log only grew, cold replays crept toward the CPU limit, and the room wedged. All of that
machinery bought convergence-without-a-server that the topology never uses: every write
already flows through one DO, which can simply *be* the authority.

The sidebar's data is a keyed set of rows with independently-updatable scalar fields —
a replicated table, not a document. The registry stores **current state only**:

- 10,000 sessions ≈ a few MB of rows, bounded forever; history is discarded the moment it
  stops being true.
- The DO cold-starts by reading a SQLite table. No replay, no wasm, no compaction, no
  fold budgets, no wedge class.
- Conflict semantics are unchanged in practice: the Loro schema resolved same-field
  conflicts by last-write-wins map sets; the registry runs the same rule as ~40 lines of
  auditable code (per-field hybrid logical clocks) instead of a black-box wasm library.

Session docs (transcripts) stay on Loro — concurrent text has no "newest wins" answer,
and that side is measured and healthy.

## Topology

```
engine A ── RegistryDoc (rows + pending ops, SQLite-persisted) ── RegistryClient ─┐
                                                                                  ├─ RegistryRoom DO (reg1/{org}/{user})
engine B ── RegistryDoc ── RegistryClient ────────────────────────────────────────┘   rows table + seq counter
```

- **RegistryRoom DO** (`relay/src/registry-room.ts`): authoritative row table in DO SQLite.
  Applies pushed ops with per-field LWW (HLC compare), bumps a monotonic `seq` per batch,
  broadcasts merged rows to every socket. Cursor sync: a client joining with `cursor=N`
  gets only rows with `seq > N`. Pure merge logic lives in `registry-core.ts` (unit-tested;
  mirrored 1:1 in Rust).
- **RegistryDoc** (`crates/doc/src/registry.rs`): the client-side table. Authoritative rows
  (server truth) + a pending-op queue (offline writes, replayed as an overlay for reads).
  Typed API is a drop-in for the old `WorkspaceDoc`. Serialized whole into `DocsStore`
  (`registry1` snapshot row) — offline restarts keep full state, cursor, and queue.
- **RegistryClient** (`crates/sync/src/registry.rs`): WS transport — hello/cursor handshake,
  push/ack, rows broadcasts, presence, probe/redial liveness (same deaf-socket discipline
  as `RoomClient`), reconnect with backoff. Fills the same `RoomStatsSnapshot` the
  SyncStatus RPC and `nia sync` already render.

## Wire protocol (JSON text frames)

Client→server:

| frame | shape |
|---|---|
| hello | `{t:"hello", cursor: number\|null, device}` — must be first |
| push | `{t:"push", batch, ops: [Op]}` |
| presence | `{t:"presence", at}` |
| probe | `{t:"probe"}` |

Server→client:

| frame | shape |
|---|---|
| state | `{t:"state", seq, full, rows, gcFloor, digest, presence}` — hello reply; `full=false` ⇒ rows are the `seq > cursor` delta. `cursor: 0` (and the HTTPS `since=0`) means "the whole table": the relay answers `full=true`, and the client reads the body as full state even if an older relay said otherwise |
| rows | `{t:"rows", seq, rows}` — merged full rows for every touched row, broadcast to all sockets |
| ack | `{t:"ack", batch, seq, applied, missing}` — `missing` lists `{kind, id}` for every `update` the room could not apply because it has no such row (it never invents one); the writer re-sends those rows as full upserts, or its optimistic batch would retire and the change vanish |
| presence | `{t:"presence", device, at}` |
| probe-ok | `{t:"probe-ok", seq, digest}` |

`Op = {kind, id, op: "upsert"|"update"|"delete", set?: {field: value|null}, hlc, clocks?}`
`Row = {kind, id, seq, deleted, delHlc?, fields, clocks}`

## Merge rules (identical in TS and Rust; shared test vectors)

- HLC strings `"{ms:013}-{counter:06}-{device}"` — lexicographic order = causal order,
  device id breaks ties totally.
- A field set applies iff its clock > the stored clock for that field. `null` deletes the
  field (still a clocked write).
- `update` ops never create or revive rows (the old "never invent rows" discipline);
  `upsert` creates, and revives a tombstone iff newer than `delHlc` — or iff the pusher
  is the device the row belonged to (`deviceId`, which is not sealed: the relay routes
  rows by it). A device that was removed from the group takes its own rows back when it
  joins again, whatever clock it pushes them with; nobody else can claim them.
- `delete` tombstones iff newer than every… no: iff newer than `delHlc`; fields/clocks are
  cleared, except the row's owner (`deviceId`) — a tombstone still says whose row it was.
  Removing a device from a group tombstones its rows and keeps their content behind the
  tombstone: the device may join the group again, and then its own work is its own again
  (the relay revives exactly those rows on the join). Tombstones GC after 30 days (daily
  alarm); `gcFloor` forces a full resync for cursors older than the horizon.
- Re-applying any op is a no-op (`>` compare) — reconnect re-pushes are idempotent by
  construction.

## Cursor + recovery

- `seq` bumps once per accepted batch; every touched row is stamped with it. Delta sync is
  `SELECT * WHERE seq > cursor`. The room's head is derived from the table (`MAX(seq)`, or
  `gcFloor` when GC removed the top rows), so it can't disagree with the rows.
- Server behind the client (`state.seq < cursor`, e.g. wiped DO storage): the client keeps
  its rows and re-seeds the server from them with **original per-field clocks** (`clocks`
  on the op) — the ws4 manual repair recipe, automated and lossless.
- Local-only rows on a full resync re-seed the same way, and so does a row whose local
  clocks are NEWER than the room's copy (the room lost or rolled back a row this replica
  already wrote — a plain replace would keep the stale copy for good). Unpushed writes
  always live in the pending queue and replay over whatever the server returns.
- A write the room could not apply because it lacks the row (`ack.missing`) re-seeds that
  row immediately, from the local view including the write that triggered it. This is the
  case a cursor/digest check cannot catch while the workspace is busy: restored chats
  whose rows never reached the room used to "flash and come back" on archive.

## Divergence detection

The 60 s quiet-room probe is a checkpoint, not just a liveness ping:

- `probe-ok.seq` must equal the replica's cursor. A higher seq means a merged-row
  broadcast was lost; a lower one means the room reset. Either redials, and the fresh
  hello pulls the delta from the honest cursor.
- `state.digest` / `probe-ok.digest` is FNV-1a over a canonical encoding of the WHOLE
  table (sorted by kind/id; `seq` excluded). The replica computes the same value. A
  mismatch at an equal seq means the two tables disagree about content, so the client
  forces the next hello to be full (`cursor=0`) — one state frame repairs it instead of
  a row-by-row diff. The relay caches the digest per `seq`; the hash cost is paid on
  write, not on every probe.
- Comparison is skipped while local writes are queued (the room cannot hold rows this
  replica has not pushed) and after four consecutive failed full resyncs, which is a
  version/hash mismatch rather than a lost row.
- A room that lost rows while its `seq` kept moving is invisible to every cursor check.
  Each `CURRENT_RESYNC_EPOCH` bump zeroes the persisted cursor once, so the next boot's
  full hello re-seeds every local-only row (epoch 2 = the restored-chats incident).

## Write cost

The room is billed per SQLite row written, index entries included. A push writes only the
rows it moves: two billed rows each (the row and its `rows_seq` entry). Nothing is stored
per push besides: the stored copy of `seq`, the per-device push counts and the push log
are kept in memory and flushed by the alarm at most every five minutes, and the backup
mark is written once per backup cycle. `/stats` shows `writesSinceStart`, the billed rows
the object wrote since it last started.

Writers keep their rows quiet too:

- A session row is restamped (`updatedAt`) only while it says something that expires
  (a live status, running subagents, background processes, a wait), and at most every
  `SESSION_HEARTBEAT_MS` (25 s, checked every 5 s, so never more than 30 s apart).
  Shipped readers drop such a row after 45 s with no other signal, so this is as slow as
  they allow with room for delivery and clock skew. A session parked idle
  after its turn is not restamped at all; it used to be every 15 s for 30 minutes.
- `lastMessagePreview`/`lastMessageAt` are written when a message is sent and when a
  segment ends, never per streamed delta.
- Host stamps that repeat every turn (harness session, source context, branch, checkout,
  cwd, `roomGen`) push only fields whose value changed.

Rolling the edge back past the derived head needs `REGISTRY_ROOM_WRITE_THROUGH=1` and one
flush (five minutes) first: older code reads the stored `seq`, and a stale one would stamp
new rows below cursors clients already hold.

## Migration (instant, on first boot after update)

`WorkspaceHost::open`: if no `registry1` snapshot exists, read the legacy `workspace2`
Loro snapshot, convert every row into pending upsert ops (HLCs derived from the rows' own
timestamps, so genuinely-newer live writes beat migrated values), and save. The UI reads
the overlay immediately — zero visible gap. Each device seeds the same converged values
idempotently; the old `ws4` rooms are simply never joined again (hibernated, ~zero cost).
The legacy snapshot is retained for rollback.

## Known limits and follow-ups

Found while reviewing the local-first change (ADR 0003). None of them breaks the
local-first guarantee: with the relay down, local sessions stay fully usable.

- **A full resync holds the registry lock.** `apply_state` (`crates/doc/src/registry.rs`)
  opens every incoming row (one AES-GCM open per private field), rebuilds the whole
  map and computes the re-seed set under a single `std::sync::Mutex`. A few thousand
  rows means a few hundred milliseconds in which local writes (`mutate`) and list
  reads wait. It is a pause, not a hang, and it happens on every full hello — the
  first connect, a reset cursor, or a digest disagreement. Follow-ups, cheapest
  first:
  1. Open the incoming rows **outside** the lock — they are parsed outside it already
     (`parse_pull` runs before the lock is taken) — and keep only the map swap and
     the seed comparison inside. No wire or storage change.
  2. Chunk the `state` frame: send `state{full:true, rows:[], total:N}` and then N
     `rows` frames, each applied under its own short lock, so the sidebar fills in
     progressively. The seed computation must then run once, at the end — running it
     per chunk would re-seed rows that are merely on their way.
  3. UI-only mitigation: publish the list in slices while the apply runs.

  Deferred for now — the cost is a pause on the first sync back from an outage, and
  it grows with the number of rows, not with the size of a session.
- **The first boot after the workspace migration copies the whole old store.**
  `adopt_workspace_store` (`crates/engine/src/profile.rs`) runs synchronously on the
  engine's start path and byte-copies the tree, so a multi-GB store makes that first
  start slow — and the user sees no progress, because the app is still waiting for
  the engine. Accepted for now. The fix is `clonefile` (APFS copy-on-write: instant
  and free on the same volume) with `std::fs::copy` as the fallback; if the copy has
  to stay a copy, a `progress` field in `workspace-store.json` would give the app
  something to show while it waits.
- **The pending queue is bounded by rows, not by edits.** `coalesce_unsent` merges
  successive writes to the same row, so the queue grows with the number of distinct
  rows touched while offline, not with how often they were touched. It is persisted
  (a restart does not lose it) and chunked to the relay's per-op and per-batch caps.
  Its one real effect: while the queue is non-empty the digest comparison is skipped,
  so the window right after a long outage is exactly the window in which a silently
  dropped row is least likely to be noticed. Deferred.
- **A `digestV2` drift disables divergence detection.** The two implementations (Rust
  `digest_rows_with`, TypeScript `digestRowsWith`) are held together by pinned
  vectors: one single row, plus a whole table (several kinds, a tombstone, a
  boolean and an array, rows entered out of order) — `the_public_digest_agrees_on_a_full_table`
  and `relay/test/digest.test.ts` must pin the same values. If they ever disagree,
  every comparison mismatches: the client re-pulls
  the full table four times and then stops comparing (`attempt > 3`). No data is
  lost — the local replica is authoritative and re-seeds the room — but the probe
  stops being the detector for rows the relay dropped silently, until the next
  reconnect.

The local-first invariant itself is pinned by
`local_actions_answer_at_once_while_the_relay_is_a_black_hole`
(`crates/engine/tests/local_first.rs`): a relay that accepts connections and never
answers must not slow any local write down, and `PairingStatus` must answer with
this device's own state within ten seconds.

## Parity notes

- Presence stays ephemeral: in-memory map in the DO, 15s beats, 45s freshness window,
  same relay-probe fallback and deaf-socket tripwire in the host.
- Per-device push attribution (`pushOutcomes`) is on `/registry/:orgId/stats` from day one —
  the only per-device surface that made the 2026-08-05 incident debuggable.
- Nightly R2 backup of the row table (seq-monotonic guard), `/registry/:orgId/rows` repair
  read, `POST /registry/:orgId/reset` operator wipe (fleet re-seeds automatically).
- Legacy `/workspace/*` routes remain for older engine builds; nothing new joins them.

## Repository looks

A project's name and icon belong to its repository, so every copy of it shows the
same ones. A `repositoryLooks` row holds them, keyed by the sha-256 of the shared
`repositoryId` (which may name a subfolder in any spelling, so can't be an id itself).
A `local:` or absent identity shares nothing: that folder keeps its own fields.

A set writes `name` or `icon` to the look row and to the one space it was made on, in
one batch. `RegistryDoc` decides what a space reads, per field: the newest clock among
the look row and its copies' fields. So disagreements settle with no migration, and
what an older engine (refused this kind, and not shown it) writes to
its own row still reaches copies on current engines. A field written by a row's
creating upsert (same clock as `createdAt`) counts only if it says something: a null,
or the folder's own name, is no choice. Older engines ignore the unknown kind and read
each row's own fields. The row outlives its copies: a repository added again gets its
look back.

## Sidebar sections

Signed-in profiles store section metadata in `sidebarSections` rows and session
placement in `sidebarLocations` rows in the same per-user registry as pins.
A session's single `location` field is either a section ID, `pinned`, or empty.
Concurrent placements converge by field clock; renaming and collapsing a section
update separate fields. Deletion marks the section deleted without deleting chats.
Archived chats retain membership. Section IDs are never reused or revived.

Sections and their members keep a placed order through `orderKey` fields, minted
between the neighbours' keys as pins are. A section's key lives on its own
`sidebarSections` row, so concurrent moves of one section converge by clock and
moves of different sections both survive. Sections no move has keyed yet (all of
them before the first reorder, and any an older app creates) follow the keyed
ones by creation. Moving sections is desktop-only and needs an engine advertising
`sidebar-section-order-v1`; apps that predate it keep showing creation order.

The existing sidebar preferences watch includes sections. Pin and section intents
share the UI's ordered optimistic queue; a rejected write reveals the latest
confirmed state. Later pin toggles from older apps still take effect through their
existing `pinned` field clocks. Section syncing itself requires an updated app.

Legacy per-profile UI sections import after an authoritative registry snapshot.
Import skips existing section IDs (including deleted ones) and existing explicit
placements, so replay does not overwrite newer edits. The engine persists the
registry snapshot and outbox before acknowledging migration; only then does the
UI remove its legacy copy. A failed migration retains that copy and can retry on
a new engine attachment/restart. Local workspaces continue using local settings.
The deployed generic registry protocol already accepts these row kinds.
