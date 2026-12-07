// Relay persistence: one SQLite database, no private key material ever.
//
// See docs/plans/2026-12-02-device-pairing.md ("Data model"). Columns that hold
// public keys store lowercase hex so the wire format and the database agree and
// nothing depends on driver blob quirks.

import { DatabaseSync } from "node:sqlite";

export const SCHEMA_VERSION = 1;

export function openDatabase(path = ":memory:"): DatabaseSync {
  const db = new DatabaseSync(path);
  db.exec("PRAGMA journal_mode = WAL");
  db.exec("PRAGMA foreign_keys = ON");
  db.exec(`
    CREATE TABLE IF NOT EXISTS meta (
      key   TEXT PRIMARY KEY,
      value TEXT NOT NULL
    );

    CREATE TABLE IF NOT EXISTS device (
      id         TEXT PRIMARY KEY,          -- hex fingerprint of sign_pub
      sign_pub   TEXT NOT NULL,
      kex_pub    TEXT NOT NULL,
      -- Ed25519 signature by sign_pub over the kex key. Binding the two is
      -- what stops a relay from substituting its own key-agreement key when
      -- it hands a peer's key over — the substitution is the one way a
      -- "transport only" relay could sit in the middle of the group key.
      kex_sig    TEXT,
      name       TEXT,
      created_at INTEGER NOT NULL,
      last_seen  INTEGER
    );

    -- "group" is reserved in SQL; the table is grp.
    -- key_peer is the device this group's key was agreed with, when the
    -- group was opened by a match code: the key is X25519 over that pair,
    -- so both sides have to know who the other one is.
    CREATE TABLE IF NOT EXISTS grp (
      id         TEXT PRIMARY KEY,
      created_at INTEGER NOT NULL,
      key_seed   TEXT,
      key_peer   TEXT
    );

    -- Match codes: one row per code a device has opened a group with. The
    -- relay stores the code stretched (PBKDF2), so it can check a typed code
    -- without ever holding one.
    CREATE TABLE IF NOT EXISTS pair_code (
      verifier   TEXT PRIMARY KEY,          -- PBKDF2(code, salt), hex
      salt       TEXT NOT NULL,
      device_id  TEXT NOT NULL,             -- the device that showed the code
      sign_pub   TEXT NOT NULL,
      kex_pub    TEXT NOT NULL,
      group_id   TEXT NOT NULL,
      expires_at INTEGER NOT NULL,
      used_at    INTEGER,
      used_by    TEXT,                      -- the device that spent it
      created_at INTEGER NOT NULL DEFAULT 0
    );
    CREATE INDEX IF NOT EXISTS pair_code_device ON pair_code(device_id);

    CREATE TABLE IF NOT EXISTS member (
      group_id   TEXT NOT NULL REFERENCES grp(id) ON DELETE CASCADE,
      device_id  TEXT NOT NULL REFERENCES device(id),
      joined_at  INTEGER NOT NULL,
      revoked_at INTEGER,
      PRIMARY KEY (group_id, device_id)
    );
    CREATE INDEX IF NOT EXISTS member_device ON member(device_id);

    -- Group keys in transit: one member wraps a key to another's X25519 key
    -- and the relay hands the ciphertext over. Opaque here, consumed once.
    CREATE TABLE IF NOT EXISTS key_delivery (
      id          TEXT PRIMARY KEY,
      device_id   TEXT NOT NULL,            -- the addressee
      group_id    TEXT NOT NULL,
      wrapped_key TEXT NOT NULL,            -- JSON, opaque to the relay
      created_at  INTEGER NOT NULL,
      consumed_at INTEGER
    );
    CREATE INDEX IF NOT EXISTS key_delivery_device ON key_delivery(device_id, consumed_at);

    -- Registry rows: current state only, one bag of fields per (kind, id),
    -- each field carrying the HLC of its last write (docs/registry-sync.md).
    CREATE TABLE IF NOT EXISTS registry_meta (
      group_id TEXT PRIMARY KEY,
      seq      INTEGER NOT NULL
    );

    CREATE TABLE IF NOT EXISTS registry_row (
      group_id  TEXT NOT NULL,
      kind      TEXT NOT NULL,
      id        TEXT NOT NULL,
      seq       INTEGER NOT NULL,
      deleted   INTEGER NOT NULL,
      del_hlc   TEXT,
      fields    TEXT NOT NULL,
      clocks    TEXT NOT NULL,
      PRIMARY KEY (group_id, kind, id)
    );
    CREATE INDEX IF NOT EXISTS registry_row_seq ON registry_row(group_id, seq);

    -- Server-side conversation of a chat2 room (opaque, end-to-end encrypted
    -- by the clients); the relay only orders and stores it.
    CREATE TABLE IF NOT EXISTS chat_row (
      chat_id   TEXT NOT NULL,
      seq       INTEGER NOT NULL,
      batch_id  TEXT,
      device_id TEXT NOT NULL,
      body      BLOB NOT NULL,
      created_at INTEGER NOT NULL,
      PRIMARY KEY (chat_id, seq)
    );

    -- Which group a chat belongs to (the first paired device to touch it
    -- claims it), plus its log's floor and checkpoint pointers.
    CREATE TABLE IF NOT EXISTS chat_room (
      chat_id         TEXT PRIMARY KEY,
      group_id        TEXT NOT NULL,
      claimed_by      TEXT NOT NULL,
      head_seq        INTEGER NOT NULL DEFAULT 0,
      seq_floor       INTEGER NOT NULL DEFAULT 0,
      checkpoint_seq  INTEGER NOT NULL DEFAULT 0,
      checkpoint_size INTEGER NOT NULL DEFAULT 0,
      checkpoint_at   INTEGER NOT NULL DEFAULT 0,
      created_at      INTEGER NOT NULL
    );
    CREATE INDEX IF NOT EXISTS chat_row_batch ON chat_row(chat_id, batch_id);

    -- Chat blobs: the client-built checkpoint, its frontier, the staged
    -- checkpoint upload, and the host-published /tail and /diff sidecars.
    CREATE TABLE IF NOT EXISTS chat_blob (
      chat_id    TEXT NOT NULL,
      name       TEXT NOT NULL,
      bytes      BLOB NOT NULL,
      type       TEXT,
      updated_at INTEGER NOT NULL,
      PRIMARY KEY (chat_id, name)
    );

    -- Durable command nudges: one row per chat whose doc has pending work.
    -- The host replays them on join; a nudgeAck host retires its own copies.
    CREATE TABLE IF NOT EXISTS nudge (
      device_id TEXT NOT NULL,
      chat_id   TEXT NOT NULL,
      token     TEXT NOT NULL,
      queued_at INTEGER NOT NULL,
      PRIMARY KEY (device_id, chat_id)
    );

    -- Wildcard receipt: a nudge was dropped at the cap, so every chat needs a
    -- sweep on the host's next join. One row per device.
    CREATE TABLE IF NOT EXISTS nudge_reconcile (
      device_id TEXT PRIMARY KEY,
      token     TEXT NOT NULL
    );
  `);
  db.prepare("INSERT OR IGNORE INTO meta(key, value) VALUES ('schema', ?)").run(String(SCHEMA_VERSION));
  // Older databases predate the group's key_peer column; SQLite has no
  // "ADD COLUMN IF NOT EXISTS", so check and add.
  const groupColumns = db.prepare("PRAGMA table_info(grp)").all() as { name: string }[];
  if (!groupColumns.some((column) => column.name === "key_peer")) {
    db.exec("ALTER TABLE grp ADD COLUMN key_peer TEXT");
  }
  if (!groupColumns.some((column) => column.name === "key_seed")) {
    db.exec("ALTER TABLE grp ADD COLUMN key_seed TEXT");
  }
  const deviceColumns = db.prepare("PRAGMA table_info(device)").all() as { name: string }[];
  if (!deviceColumns.some((column) => column.name === "kex_sig")) {
    db.exec("ALTER TABLE device ADD COLUMN kex_sig TEXT");
  }
  // Codes spent before `used_by` existed cannot be matched to the device that
  // spent them, so a lost-answer retry of one still answers 409 (once).
  const codeColumns = db.prepare("PRAGMA table_info(pair_code)").all() as { name: string }[];
  if (!codeColumns.some((column) => column.name === "used_by")) {
    db.exec("ALTER TABLE pair_code ADD COLUMN used_by TEXT");
  }
  return db;
}

export interface DeviceRow {
  id: string;
  sign_pub: string;
  kex_pub: string;
  kex_sig: string | null;
  name: string | null;
  created_at: number;
  last_seen: number | null;
}

export interface ClaimRow {
  code_id: string;
  code_blob: string;
  device_id: string;
  expires_at: number;
  consumed_at: number | null;
}

export interface PendingRow {
  claim_id: string;
  device_id: string;
  payload: string;
  created_at: number;
}

/** Insert a device on first sight; refresh its keys and presence after. */
export function upsertDevice(
  db: DatabaseSync,
  device: { id: string; signPub: string; kexPub: string; kexSig?: string | null; name?: string | null },
  now: number,
): void {
  db.prepare(
    `INSERT INTO device (id, sign_pub, kex_pub, kex_sig, name, created_at, last_seen)
     VALUES (?, ?, ?, ?, ?, ?, ?)
     ON CONFLICT(id) DO UPDATE SET
       sign_pub = excluded.sign_pub,
       kex_pub = excluded.kex_pub,
       kex_sig = COALESCE(excluded.kex_sig, device.kex_sig),
       name = COALESCE(excluded.name, device.name),
       last_seen = excluded.last_seen`,
  ).run(device.id, device.signPub, device.kexPub, device.kexSig ?? null, device.name ?? null, now, now);
}

export function deviceSignPub(db: DatabaseSync, deviceId: string): string | undefined {
  const row = db.prepare("SELECT sign_pub FROM device WHERE id = ?").get(deviceId) as
    | { sign_pub: string }
    | undefined;
  return row?.sign_pub;
}

export function deviceRow(db: DatabaseSync, deviceId: string): DeviceRow | undefined {
  return db.prepare("SELECT * FROM device WHERE id = ?").get(deviceId) as DeviceRow | undefined;
}

export function touchDevice(db: DatabaseSync, deviceId: string, now: number): void {
  db.prepare("UPDATE device SET last_seen = ? WHERE id = ?").run(now, deviceId);
}

/** Group ids the device is still a member of. */
export function groupsOf(db: DatabaseSync, deviceId: string): string[] {
  const rows = db
    .prepare("SELECT group_id FROM member WHERE device_id = ? AND revoked_at IS NULL")
    .all(deviceId) as { group_id: string }[];
  return rows.map((row) => row.group_id);
}

/** Whether `deviceId` may read or write this group's rooms. */
export function isMember(db: DatabaseSync, groupId: string, deviceId: string): boolean {
  if (!/^[0-9a-f]{32}$/.test(groupId)) return false;
  const row = db
    .prepare("SELECT 1 AS ok FROM member WHERE group_id = ? AND device_id = ? AND revoked_at IS NULL")
    .get(groupId, deviceId) as { ok: number } | undefined;
  return row !== undefined;
}

/**
 * The first group both devices are live members of — the relay's only
 * authorization for one device reaching another's room.
 */
export function sharedGroup(
  db: DatabaseSync,
  a: string,
  b: string,
): string | undefined {
  const row = db
    .prepare(
      `SELECT a.group_id AS group_id
         FROM member a JOIN member b ON a.group_id = b.group_id
        WHERE a.device_id = ? AND b.device_id = ?
          AND a.revoked_at IS NULL AND b.revoked_at IS NULL
        ORDER BY a.group_id ASC
        LIMIT 1`,
    )
    .get(a, b) as { group_id: string } | undefined;
  return row?.group_id;
}

export function ensureGroup(db: DatabaseSync, groupId: string, now: number): void {
  db.prepare("INSERT OR IGNORE INTO grp (id, created_at) VALUES (?, ?)").run(groupId, now);
}

/** Whether a group has ever been opened (member rows may all be revoked). */
export function groupExists(db: DatabaseSync, groupId: string): boolean {
  if (!/^[0-9a-f]{32}$/.test(groupId)) return false;
  const row = db.prepare("SELECT 1 AS ok FROM grp WHERE id = ?").get(groupId) as
    | { ok: number }
    | undefined;
  return row !== undefined;
}

/** The device this group's key was agreed with, when it was opened by a code. */
export function groupKeyPeer(db: DatabaseSync, groupId: string): string | undefined {
  const row = db.prepare("SELECT key_peer FROM grp WHERE id = ?").get(groupId) as
    | { key_peer: string | null }
    | undefined;
  return row?.key_peer ?? undefined;
}

/** Remember who a group's key was agreed with (the pair that opened it). */
export function setGroupKeyPeer(
  db: DatabaseSync,
  groupId: string,
  deviceId: string,
): void {
  db.prepare("UPDATE grp SET key_peer = ? WHERE id = ?").run(deviceId, groupId);
}

/** The device a group's key hangs off: the one that opened the group. */
export function groupKeySeed(db: DatabaseSync, groupId: string): string | undefined {
  const row = db.prepare("SELECT key_seed FROM grp WHERE id = ?").get(groupId) as
    | { key_seed: string | null }
    | undefined;
  return row?.key_seed ?? undefined;
}

/** Remember the device a group's key hangs off. */
export function setGroupKeySeed(
  db: DatabaseSync,
  groupId: string,
  deviceId: string,
): void {
  db.prepare("UPDATE grp SET key_seed = ? WHERE id = ?").run(deviceId, groupId);
}

/**
 * The group's key hangs off the pair that opened it: `key_seed` is the
 * device that opened it, `key_peer` the one it agreed the key with. Both
 * are devices, so both can leave.
 *
 * When one does, the group keeps pointing at a device that is no longer a
 * member — and the survivor that was half of the pair can no longer derive
 * the key, because the relay named a partner it can no longer reach. It
 * then waits for a member to hand the key over, and nobody can: the only
 * members left are the ones that hold it.
 *
 * So the pointers are repaired here: a pointer at a device that left the
 * group is cleared. The pair is then unknown, and the survivor that holds
 * the key hands it over like any other joiner.
 */
export function clearStaleGroupKeyPointers(
  db: DatabaseSync,
  groupId: string,
): void {
  const row = db.prepare("SELECT key_seed, key_peer FROM grp WHERE id = ?").get(groupId) as
    | { key_seed: string | null; key_peer: string | null }
    | undefined;
  if (row === undefined) return;
  const live = (deviceId: string | null): boolean =>
    deviceId !== null &&
    db
      .prepare(
        "SELECT 1 AS ok FROM member WHERE group_id = ? AND device_id = ? AND revoked_at IS NULL",
      )
      .get(groupId, deviceId) !== undefined;
  if (!live(row.key_seed)) {
    db.prepare("UPDATE grp SET key_seed = NULL WHERE id = ?").run(groupId);
  }
  if (!live(row.key_peer)) {
    db.prepare("UPDATE grp SET key_peer = NULL WHERE id = ?").run(groupId);
  }
}

export function addMember(
  db: DatabaseSync,
  groupId: string,
  deviceId: string,
  now: number,
): void {
  db.prepare(
    `INSERT INTO member (group_id, device_id, joined_at, revoked_at)
     VALUES (?, ?, ?, NULL)
     ON CONFLICT(group_id, device_id) DO UPDATE SET revoked_at = NULL`,
  ).run(groupId, deviceId, now);
}

export interface MemberRow {
  device_id: string;
  sign_pub: string;
  kex_pub: string;
  kex_sig: string | null;
  name: string | null;
  joined_at: number;
  last_seen: number | null;
}

/** Live members of a group, owner first by join time. */
export function groupMembers(db: DatabaseSync, groupId: string): MemberRow[] {
  return db
    .prepare(
      `SELECT m.device_id AS device_id, d.sign_pub AS sign_pub, d.kex_pub AS kex_pub,
              d.kex_sig AS kex_sig, d.name AS name,
              m.joined_at AS joined_at, d.last_seen AS last_seen
         FROM member m JOIN device d ON d.id = m.device_id
        WHERE m.group_id = ? AND m.revoked_at IS NULL
        ORDER BY m.joined_at ASC, m.device_id ASC`,
    )
    .all(groupId) as unknown as MemberRow[];
}

/**
 * Star-membership merge: every non-revoked group of `devices` plus the
 * requested id collapse into one group. The survivor is the lexicographically
 * smallest id, so concurrent pairings agree without a coordinator.
 */
export function mergeGroups(
  db: DatabaseSync,
  devices: string[],
  requestedGroupId: string,
  now: number,
): string {
  const candidates = new Set<string>([requestedGroupId]);
  for (const device of devices) {
    for (const groupId of groupsOf(db, device)) candidates.add(groupId);
  }
  const survivor = [...candidates].sort()[0]!;

  ensureGroup(db, survivor, now);
  carryTheGroupKey(db, survivor, candidates);
  for (const groupId of candidates) {
    if (groupId === survivor) continue;
    db.prepare(
      `INSERT OR IGNORE INTO member (group_id, device_id, joined_at, revoked_at)
       SELECT ?, device_id, joined_at, revoked_at FROM member WHERE group_id = ?`,
    ).run(survivor, groupId);
    db.prepare("DELETE FROM member WHERE group_id = ?").run(groupId);
    db.prepare("DELETE FROM grp WHERE id = ?").run(groupId);
  }
  return survivor;
}

/**
 * Keep a merged group's key instead of losing it with the group it came from.
 *
 * A group's key is X25519 over the pair that opened it, so the members that
 * hold it are the only ones that can read what they wrote under it. Merging
 * two groups used to drop that key: the surviving group had none of its own,
 * a fresh key was agreed over the new pair, and every row the old members
 * had written became unreadable — to them, on their own devices.
 *
 * So the merged group keeps the key of the group that had one. The devices
 * that already read and write under it go on doing so, and a newcomer is
 * handed that same key by a member, exactly like any other joiner.
 *
 * A group has a key once the pair that agreed it is known — `key_peer`. The
 * seed alone does not say so: a group that was opened but never joined has
 * a seed and no key yet.
 *
 * Two groups with two different keys cannot both be kept: one key is the
 * group's key, and the rows written under the other stay where they are. The
 * survivor's own key wins, since it is the one the group is addressed by.
 */
function carryTheGroupKey(
  db: DatabaseSync,
  survivor: string,
  candidates: Set<string>,
): void {
  if (groupKeyPeer(db, survivor) !== undefined) return;
  const keyed = [...candidates]
    .filter((groupId) => groupId !== survivor)
    .filter((groupId) => groupKeyPeer(db, groupId) !== undefined)
    .sort();
  const from = keyed[0];
  if (from === undefined) return;
  const seed = groupKeySeed(db, from);
  const peer = groupKeyPeer(db, from);
  if (seed !== undefined) setGroupKeySeed(db, survivor, seed);
  if (peer !== undefined) setGroupKeyPeer(db, survivor, peer);
}

/** Remove a device from every group it shares with `byDeviceId`. */
export function revokeDevice(db: DatabaseSync, byDeviceId: string, deviceId: string, now: number): string[] {
  const shared = db
    .prepare(
      `SELECT a.group_id AS group_id
         FROM member a JOIN member b ON a.group_id = b.group_id
        WHERE a.device_id = ? AND b.device_id = ?
          AND a.revoked_at IS NULL AND b.revoked_at IS NULL`,
    )
    .all(byDeviceId, deviceId) as { group_id: string }[];
  const groupIds = shared.map((row) => row.group_id);
  for (const groupId of groupIds) {
    db.prepare("UPDATE member SET revoked_at = ? WHERE group_id = ? AND device_id = ?").run(
      now,
      groupId,
      deviceId,
    );
  }
  return groupIds;
}
