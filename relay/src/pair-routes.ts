// The `/pair/*` API (docs/plans/2026-12-02-device-pairing.md, "API").
//
// Handlers are plain functions over a request record so the protocol can be
// tested without sockets; server.ts only adapts node:http to them.

import type { DatabaseSync } from "node:sqlite";
import {
  CODE_TTL_SECS,
  PairingCodeError,
  fingerprint,
  fromHex,
  hex,
  matchCodeVerifier,
  parseMatchCode,
  pepperedVerifier,
  verifyKexAttestation,
} from "./pair-code.ts";
import {
  DeviceAuthError,
  bearerToken,
  verifyDeviceJwt,
} from "./device-auth.ts";
import {
  addMember,
  clearStaleGroupKeyPointers,
  deviceRow,
  deviceSignPub,
  ensureGroup,
  groupExists,
  groupKeyPeer,
  groupKeySeed,
  groupHasKey,
  groupMembers,
  groupsOf,
  isMember,
  mergeGroups,
  revokeDevice,
  revokedGroupsOf,
  setGroupHasKey,
  setGroupKeyPeer,
  setGroupKeySeed,
  sharedGroup,
  touchDevice,
  upsertDevice,
} from "./db.ts";
import { RegistryStore } from "./registry-room.ts";
import type { Row } from "./registry-core.ts";
import { randomUUID } from "node:crypto";

/** The relay's audience claim; clients sign `aud = "relay"`. */
export const RELAY_AUDIENCE = "relay";/**
 * How many match codes may be open (registered, unused, unexpired) at once.
 *
 * Recognising a typed code costs one PBKDF2 per open row — the relay stores
 * the stretched code, not the code, so it can only try each open row's salt.
 * That cost is what makes sweeping the code space expensive, and it is also
 * work an unauthenticated caller can ask the relay to do on its single
 * thread. Capping the open rows bounds what one request can cost. A
 * self-hosted relay serves a handful of pairings at a time; sixty-four
 * simultaneous ten-minute windows is far more than that.
 */
export const MAX_OPEN_CODES = 64;
/**
 * The audience a device signs when it opens a group. A device that has never
 * spoken to the relay has no row yet, so it cannot be looked up; it proves
 * itself with a token over the key it presents instead.
 */
export const REGISTER_AUDIENCE = "relay-register";

export class HttpError extends Error {
  readonly status: number;

  constructor(status: number, message: string) {
    super(message);
    this.name = "HttpError";
    this.status = status;
  }
}

export interface Request {
  method: string;
  path: string;
  headers: Record<string, string | undefined>;
  body: unknown;
  /** Peer address, when the adapter knows it — a second throttle dimension. */
  remote?: string;
  /** The query string, when the adapter has one. */
  query?: string;
}

export interface Response {
  status: number;
  body: unknown;
}

export interface PairContext {
  db: DatabaseSync;
  /** Seconds since the epoch; tests pin it. */
  now: () => number;
  /** Claims accepted per device inside the window. */
  claimRateLimit?: { max: number; windowSecs: number };
  /**
   * The relay's pepper: the secret that keys the stored verifiers.
   *
   * It never goes into the database, so a leaked database holds no way to
   * check a guess — which is what makes a six-digit code safe to store.
   */
  pepper: Buffer;
  /**
   * Called when a device is removed from a group.
   *
   * The relay is the one that says who may reach which room, so it is also
   * the one that has to cut a removed device loose: a socket it opened
   * before the removal would otherwise keep carrying frames for a device
   * that is no longer a member.
   */
  onDeviceRemoved?: (deviceId: string, groupIds: string[]) => void;
  /**
   * Called when a device that had been removed joins a group again and its
   * own rows come back from the tombstone.
   *
   * The group has to hear about it: the rows were tombstoned when the device
   * left, and a row that comes back is a row the group lists again.
   */
  onRowsRevived?: (groupId: string, rows: Row[]) => void;
  /**
   * Called when a device is removed from a group and its rows are
   * tombstoned.
   *
   * The group has to hear about it: the rows are the group's to stop
   * listing, and the devices that stay learn of that from the room.
   */
  onRowsRevoked?: (groupId: string, rows: Row[]) => void;
}

/** In-memory claim throttle (the relay is a single process by design). */
export class ClaimLimiter {
  private readonly hits = new Map<string, number[]>();
  private readonly max: number;
  private readonly windowSecs: number;

  constructor(max: number, windowSecs: number) {
    this.max = max;
    this.windowSecs = windowSecs;
  }

  /** Record a claim; throws when the bucket is over its budget. */
  check(bucket: string, now: number): void {
    if (this.hits.size > 10_000) {
      for (const [key, times] of this.hits) {
        if (times.every((at) => now - at >= this.windowSecs)) this.hits.delete(key);
      }
    }
    const recent = (this.hits.get(bucket) ?? []).filter((at) => now - at < this.windowSecs);
    if (recent.length >= this.max) {
      this.hits.set(bucket, recent);
      throw new HttpError(429, "too many pairing claims; try again shortly");
    }
    recent.push(now);
    this.hits.set(bucket, recent);
  }
}

const limiter = new WeakMap<DatabaseSync, ClaimLimiter>();

function limiterFor(ctx: PairContext): ClaimLimiter {
  let instance = limiter.get(ctx.db);
  if (instance === undefined) {
    const { max, windowSecs } = ctx.claimRateLimit ?? { max: 10, windowSecs: 60 };
    instance = new ClaimLimiter(max, windowSecs);
    limiter.set(ctx.db, instance);
  }
  return instance;
}

/** Reset the shared throttle (tests that reuse a database). */
export function resetClaimLimiter(db: DatabaseSync): void {
  limiter.delete(db);
}

function requireRecord(body: unknown): Record<string, unknown> {
  if (typeof body !== "object" || body === null || Array.isArray(body)) {
    throw new HttpError(400, "expected a JSON object body");
  }
  return body as Record<string, unknown>;
}

function requireString(body: Record<string, unknown>, key: string): string {
  const value = body[key];
  if (typeof value !== "string" || value.length === 0) {
    throw new HttpError(400, `${key} is required`);
  }
  return value;
}

function requireGroupId(body: Record<string, unknown>, key: string): string {
  const value = requireString(body, key);
  try {
    if (fromHex(value).length !== 16) throw new Error("length");
  } catch {
    throw new HttpError(400, `${key} must be 32 hex characters`);
  }
  return value.toLowerCase();
}

function requireDeviceKey(body: Record<string, unknown>, key: string): Buffer {
  const value = requireString(body, key);
  try {
    const bytes = fromHex(value);
    if (bytes.length !== 32) throw new Error("length");
    return bytes;
  } catch {
    throw new HttpError(400, `${key} must be 64 hex characters`);
  }
}

/** The Ed25519 signature a device vouches its X25519 key with. */
function requireKeyAttestation(body: Record<string, unknown>, key: string): Buffer {
  const value = requireString(body, key);
  try {
    const bytes = fromHex(value);
    if (bytes.length !== 64) throw new Error("length");
    return bytes;
  } catch {
    throw new HttpError(400, `${key} must be 128 hex characters`);
  }
}

/** Resolve the caller from its relay JWT; 401 when anything is off. */
export function authenticate(ctx: PairContext, request: Request): string {
  const token = bearerToken(request.headers);
  if (token === null) {
    throw new HttpError(401, "missing bearer token");
  }
  try {
    return verifyDeviceJwt(
      token,
      (deviceId) => deviceSignPub(ctx.db, deviceId),
      RELAY_AUDIENCE,
      ctx.now(),
    );
  } catch (error) {
    if (error instanceof DeviceAuthError) {
      throw new HttpError(error.status, error.message);
    }
    throw error;
  }
}

interface ClaimPayload {
  deviceId: string;
  signPub: string;
  kexPub: string;
  name: string | null;
  wrappedKey: unknown;
  claimedAt: number;
}

function readPayload(pending: { payload: string }): ClaimPayload {
  return JSON.parse(pending.payload) as ClaimPayload;
}

/** The rows a match code opens, as the relay stores them. */
interface PairCodeRow {
  verifier: string;
  salt: string;
  device_id: string;
  sign_pub: string;
  kex_pub: string;
  group_id: string;
  expires_at: number;
  used_at: number | null;
  used_by: string | null;
}

/**
 * Drop code rows that can no longer be joined.
 *
 * A spent code is kept until it expires so a replay is told "already used"
 * rather than "not one of ours", but an EXPIRED row is dead weight: it would
 * grow the table without bound and make every join scan (and every leaked
 * copy's sweep) larger than it needs to be.
 */
function purgeExpiredCodes(ctx: PairContext, now: number): void {
  ctx.db.prepare("DELETE FROM pair_code WHERE expires_at <= ?").run(now);
}

/** How many codes a typed code could still match (unused, unexpired). */
function openCodeCount(ctx: PairContext, now: number): number {
  const row = ctx.db
    .prepare("SELECT COUNT(*) AS n FROM pair_code WHERE expires_at > ? AND used_at IS NULL")
    .get(now) as { n: number } | undefined;
  return row?.n ?? 0;
}

/**
 * Find the code a typed one names.
 *
 * The relay stores the code stretched and peppered, so the only way to
 * recognise one is to stretch the typed code with each open row's salt and
 * key it with the relay's pepper. Whoever holds the database cannot do this
 * — the pepper is not in the database — so the code space is not
 * enumerable from a leak. The stretch is slow on purpose as well: it keeps
 * a guess off the relay's event loop.
 */
function findPairCode(ctx: PairContext, code: string): PairCodeRow {
  const now = ctx.now();
  const rows = ctx.db
    .prepare(
      `SELECT * FROM pair_code
        WHERE expires_at > ?
        ORDER BY created_at DESC`,
    )
    .all(now) as unknown as (PairCodeRow & { created_at: number })[];
  for (const row of rows) {
    const salt = fromHex(row.salt);
    const verifier = pepperedVerifier(ctx.pepper, matchCodeVerifier(code, salt));
    if (verifier === row.verifier) return row;
  }
  throw new HttpError(404, "that match code is not one of ours");
}

/**
 * `POST /pair/register` — a device opens a group with a match code.
 *
 * The relay keeps the code stretched and peppered, so it can recognise a
 * typed code later without ever holding one, and without the table being
 * any use to whoever steals it. The group key is agreed with X25519
 * between the two devices, so this leaves the relay unable to read the
 * group it is opening.
 */
function register(ctx: PairContext, request: Request): Response {
  const body = requireRecord(request.body);
  const clientVerifier = requireString(body, "verifier").toLowerCase();
  const salt = requireString(body, "salt").toLowerCase();
  // What goes in the table is the client's verifier keyed by the relay's
  // pepper. The pepper is not in the database, so the table is no oracle:
  // whoever reads it cannot check a guess, so a six-digit code cannot be
  // enumerated out of a leak.
  if (!/^[0-9a-f]{64}$/.test(clientVerifier)) {
    throw new HttpError(400, "verifier is not a hex digest");
  }
  const verifier = pepperedVerifier(ctx.pepper, fromHex(clientVerifier));
  const groupId = requireGroupId(body, "group_id");
  const signPub = requireDeviceKey(body, "sign_pub");
  const kexPub = requireDeviceKey(body, "kex_pub");
  const kexSig = requireKeyAttestation(body, "kex_sig");
  const name = typeof body.name === "string" ? body.name : null;
  const now = ctx.now();

  purgeExpiredCodes(ctx, now);
  // A re-registration replaces the device's own open code (the ON CONFLICT
  // below), so only a code that is new to the table counts against the cap.
  const alreadyOpen = ctx.db
    .prepare("SELECT 1 AS ok FROM pair_code WHERE verifier = ?")
    .get(verifier);
  if (alreadyOpen === undefined && openCodeCount(ctx, now) >= MAX_OPEN_CODES) {
    throw new HttpError(503, "too many pairings are open; try again shortly");
  }

  // A device opening a group has never spoken to the relay, so it has no
  // row to look up. It proves itself instead: a token over the key it
  // presents, signed with that key's private half.
  const token = bearerToken(request.headers);
  if (token === null) {
    throw new HttpError(401, "missing bearer token");
  }
  let deviceId: string;
  try {
    deviceId = verifyDeviceJwt(token, () => hex(signPub), REGISTER_AUDIENCE, now);
  } catch (error) {
    if (error instanceof DeviceAuthError) {
      throw new HttpError(error.status, error.message);
    }
    throw error;
  }

  // The caller must own the key it presents, or a relay could impersonate it.
  if (hex(fingerprint(signPub)) !== deviceId.toLowerCase()) {
    throw new HttpError(400, "device_id does not match sign_pub");
  }
  // And the key-agreement key must be the one that identity vouches for: a
  // device that will be handed this key later has no other way to tell it
  // from a key the relay made up.
  if (!verifyKexAttestation(signPub, kexPub, kexSig)) {
    throw new HttpError(400, "kex_sig does not attest kex_pub");
  }

  // A group is opened by exactly one device, before that device has a code.
  // Once a group exists, only a live member may register against it (a
  // paired device minting a fresh code). Without this check anyone who
  // learns a group id — a revoked device still has it, and it appears in
  // room URLs that access logs record — could write itself into the group.
  // Members would then wrap the group key to it, and `addMember` would even
  // clear a revocation: the attacker becomes a peer and reads every chat.
  const existed = groupExists(ctx.db, groupId);
  if (existed && !isMember(ctx.db, groupId, deviceId.toLowerCase())) {
    throw new HttpError(403, "that group belongs to another device");
  }

  upsertDevice(ctx.db, {
    id: deviceId.toLowerCase(),
    signPub: hex(signPub),
    kexPub: hex(kexPub),
    kexSig: hex(kexSig),
    name,
  }, now);
  ensureGroup(ctx.db, groupId, now);
  addMember(ctx.db, groupId, deviceId.toLowerCase(), now);
  // The group's key hangs off this device: it is the one the first joiner
  // agrees it with. Only the device that opens the group may claim it; a
  // member minting a later code must not redirect the seed.
  if (!existed) {
    setGroupKeySeed(ctx.db, groupId, deviceId.toLowerCase());
  }

  ctx.db
    .prepare(
      `INSERT INTO pair_code (verifier, salt, device_id, sign_pub, kex_pub, group_id, expires_at, used_at, created_at)
       VALUES (?, ?, ?, ?, ?, ?, ?, NULL, ?)
       ON CONFLICT(verifier) DO UPDATE SET
         salt = excluded.salt, device_id = excluded.device_id, sign_pub = excluded.sign_pub,
         kex_pub = excluded.kex_pub, group_id = excluded.group_id,
         expires_at = excluded.expires_at, used_at = NULL, used_by = NULL,
         created_at = excluded.created_at`,
    )
    .run(
      verifier,
      salt,
      deviceId.toLowerCase(),
      hex(signPub),
      hex(kexPub),
      groupId,
      now + CODE_TTL_SECS,
      now,
    );

  return { status: 204, body: null };
}

/**
 * The answer an earlier join by this same device got, rebuilt.
 *
 * The code was spent on a join that took effect; only the answer was lost.
 * Whether this device was the key's peer still hangs off the group, so the
 * receipt can be rebuilt without having stored it.
 */
function replayJoin(ctx: PairContext, row: PairCodeRow, claimerId: string): Response {
  // The group the first join merged into. If there is none, the pairing was
  // since broken (the device was revoked): replaying must not put it back.
  const groupId = sharedGroup(ctx.db, claimerId, row.device_id);
  if (groupId === undefined) {
    throw new HttpError(409, "that match code has already been used");
  }
  if (groupKeyPeer(ctx.db, groupId) === claimerId) {
    const seedRow = deviceRow(ctx.db, row.device_id);
    return {
      status: 200,
      body: {
        groupId,
        peerKexPub: seedRow?.kex_pub ?? row.kex_pub,
        // The key is only usable when the opener's signature checks out: a
        // replayed receipt carries it too, or a lost answer would turn into
        // a key this device cannot verify.
        peerSignPub: seedRow?.sign_pub ?? row.sign_pub,
        peerKexSig: seedRow?.kex_sig ?? null,
        peerDeviceId: row.device_id,
        needsKey: false,
        expiresAt: row.expires_at,
      },
    };
  }
  // A later joiner: the group already had a key, and it is handed over.
  return {
    status: 200,
    body: {
      groupId,
      // No peer to name: written as empty strings, not null — a client
      // that reads them into a plain string fails to decode a null, which
      // turns a join that took effect into a "pairing failed" error.
      peerKexPub: "",
      peerDeviceId: "",
      needsKey: true,
      expiresAt: row.expires_at,
    },
  };
}

/**
 * The rows a device wrote, back from the tombstone.
 *
 * A device that was removed from a group left its conversations and sessions
 * behind as tombstones: the group stopped listing them, but the work was
 * never the group's to throw away. When the device joins the group again,
 * its own work is its own again — and the group hears about it, so it lists
 * the rows once more.
 */
function reviveDeviceRows(ctx: PairContext, groupId: string, deviceId: string): void {
  const revived = new RegistryStore(ctx.db, groupId).reviveDeviceRows(deviceId);
  if (revived.length > 0) ctx.onRowsRevived?.(groupId, revived);
}

/**
 * `POST /pair/join` — a device types a match code and joins the group.
 *
 * There is nobody to approve it: the code is the permission. The joiner is
 * answered with the other device's key-agreement key, and the two agree the
 * group key with X25519 — so joining costs a seat, not a key.
 */
function join(ctx: PairContext, request: Request): Response {
  const body = requireRecord(request.body);
  const codeText = requireString(body, "code");
  const claimerId = requireString(body, "device_id").toLowerCase();
  const claimerSign = requireDeviceKey(body, "sign_pub");
  const claimerKex = requireDeviceKey(body, "kex_pub");
  const claimerKexSig = requireKeyAttestation(body, "kex_sig");
  const name = typeof body.name === "string" ? body.name : null;
  const now = ctx.now();
  purgeExpiredCodes(ctx, now);

  // The throttle comes BEFORE the code lookup, and a wrong guess spends
  // budget like a right one. The lookup costs a PBKDF2 per open code — that
  // is the point of it — so a caller that never guesses right must not be
  // able to make the relay do that work at will. Counting only accepted
  // joins left an unauthenticated caller free to try code after code for
  // the cost of one connection. The device bucket is free to mint, so
  // the peer address is the budget that actually binds.
  limiterFor(ctx).check(`device:${claimerId}`, now);
  if (request.remote !== undefined) {
    limiterFor(ctx).check(`ip:${request.remote}`, now);
  }

  let code: string;
  try {
    code = parseMatchCode(codeText);
  } catch (error) {
    if (error instanceof PairingCodeError) {
      throw new HttpError(400, error.message);
    }
    throw error;
  }

  // The caller must own the key it presents, or a relay could impersonate it.
  if (hex(fingerprint(claimerSign)) !== claimerId) {
    throw new HttpError(400, "device_id does not match sign_pub");
  }
  if (!verifyKexAttestation(claimerSign, claimerKex, claimerKexSig)) {
    throw new HttpError(400, "kex_sig does not attest kex_pub");
  }

  const row = findPairCode(ctx, code);
  if (row.used_at !== null) {
    // The same device asking again with the same code: its first answer was
    // lost on the way back (a connection the relay had closed, a timeout).
    // The join already took effect and the code is spent, so answer as the
    // first call did instead of refusing a code that was right.
    if (row.used_by !== null && row.used_by === claimerId) {
      return replayJoin(ctx, row, claimerId);
    }
    throw new HttpError(409, "that match code has already been used");
  }
  if (row.device_id === claimerId) {
    throw new HttpError(409, "a device cannot pair with itself");
  }

  upsertDevice(ctx.db, {
    id: claimerId,
    signPub: hex(claimerSign),
    kexPub: hex(claimerKex),
    kexSig: hex(claimerKexSig),
    name,
  }, now);
  ctx.db
    .prepare("UPDATE pair_code SET used_at = ?, used_by = ? WHERE verifier = ?")
    .run(now, claimerId, row.verifier);

  // Star membership: the joiner's own groups collapse into the one the code
  // names, so both sides end up in one group.
  const groupId = mergeGroups(ctx.db, [claimerId, row.device_id], row.group_id, now);
  ensureGroup(ctx.db, groupId, now);
  addMember(ctx.db, groupId, claimerId, now);
  addMember(ctx.db, groupId, row.device_id, now);

  // The device's own rows come back with it. They were tombstoned when it
  // was removed from this group, and they were never the group's to throw
  // away — they were the device's work, and the device is here again.
  reviveDeviceRows(ctx, groupId, claimerId);

  // The group's key is X25519 over one pair. The first joiner agrees it with
  // the device that opened the group, and the relay says who that is, so
  // neither side has to meet. A device that joins later cannot agree it —
  // the key already exists — so a member hands it over instead.
  //
  // And a group that HAS a key keeps it. The content in the group's rooms
  // is sealed with that key: a group handed a second one ends up with two
  // sets of rows that no single key opens, and its history turns into
  // noise — every title unreadable, every conversation lost. So the only
  // question a joiner asks is "can I derive that key, or must somebody
  // hand it to me?".
  const peer = groupKeyPeer(ctx.db, groupId);
  const seed = groupKeySeed(ctx.db, groupId);
  const hasKey = groupHasKey(ctx.db, groupId);

  // The device that opened the group is the one the first joiner agrees the
  // key with; the joiner is the other end. Which is which is the relay's
  // to say, so neither side has to meet.
  if (!hasKey) {
    // The group has no key yet: this pair agrees one.
    setGroupKeyPeer(ctx.db, groupId, claimerId);
    // The merge may have moved the group; the key still hangs off the device
    // that opened it.
    setGroupKeySeed(ctx.db, groupId, row.device_id);
    setGroupHasKey(ctx.db, groupId);
    const seedRow = deviceRow(ctx.db, row.device_id);
    return {
      status: 200,
      body: {
        groupId,
        peerKexPub: seedRow?.kex_pub ?? row.kex_pub,
        peerSignPub: seedRow?.sign_pub ?? row.sign_pub,
        peerKexSig: seedRow?.kex_sig ?? null,
        peerDeviceId: row.device_id,
        needsKey: false,
        expiresAt: row.expires_at,
      },
    };
  }

  // This device is one of the two the group's key was agreed with. It can
  // agree that key again with the other end (the same two key-agreement
  // keys, the same X25519), so it is told the other's key instead of being
  // sent to wait for a hand-over it does not need — it is the very device
  // the key is handed over by.
  //
  // The pair is only known while both ends are still in the group: when one
  // of them is removed, the pointers are cleared and the key can no longer
  // be derived by anybody. It is then handed over like any other key.
  const pairEnd = peer === claimerId ? seed : seed === claimerId ? peer : undefined;
  if (pairEnd !== undefined && pairEnd !== claimerId && isMember(ctx.db, groupId, pairEnd)) {
    const other = deviceRow(ctx.db, pairEnd);
    return {
      status: 200,
      body: {
        groupId,
        peerKexPub: other?.kex_pub ?? "",
        peerSignPub: other?.sign_pub ?? "",
        peerKexSig: other?.kex_sig ?? null,
        peerDeviceId: pairEnd,
        needsKey: false,
        expiresAt: row.expires_at,
      },
    };
  }

  // Both ends of the pair are gone: nobody can agree that key any more.
  //
  // The group still HAS the key, though, and the rows in its rooms are
  // sealed with it. Agreeing a second one here would leave two sets of rows
  // that no single key opens — the group's history turns into noise, and
  // every member sees a different half of it. So the group keeps its key,
  // and the newcomer waits for a member to hand it over: whoever still holds
  // it (a member that joined later and was handed the key) can pass it on.
  //
  // If nobody holds it any more, the group's content is unreadable for
  // good — but that is a lost key, not a broken group, and a group that
  // waits is a group whose members can still recover it from each other.
  return {
    status: 200,
    body: {
      groupId,
      // No peer to name: written as empty strings, not null — a client
      // that reads them into a plain string fails to decode a null, which
      // turns a join that took effect into a "pairing failed" error.
      peerKexPub: "",
      peerDeviceId: "",
      needsKey: true,
      expiresAt: row.expires_at,
    },
  };
}

/**
 * `POST /pair/name` — the name the group's other devices see this device by.
 *
 * The relay keeps the name it shows for a device, so a rename has to reach
 * it: the other devices read the peers list, not each other.
 */
function setName(ctx: PairContext, request: Request): Response {
  const deviceId = authenticate(ctx, request);
  const body = requireRecord(request.body);
  const name = requireString(body, "name").trim();
  if (name.length === 0) {
    throw new HttpError(400, "a device needs a name");
  }
  if (name.length > 64) {
    throw new HttpError(400, "a device's name is at most 64 characters");
  }
  if (deviceRow(ctx.db, deviceId) === undefined) {
    throw new HttpError(404, "unknown device");
  }
  ctx.db.prepare("UPDATE device SET name = ? WHERE id = ?").run(name, deviceId);
  touchDevice(ctx.db, deviceId, ctx.now());
  return { status: 200, body: { name } };
}

/**
 * `POST /pair/attest` — publish the attestation of this device's
 * key-agreement key.
 *
 * A device's row carries `kex_sig` so a peer can tell the `kex_pub` it will
 * agree a group key with from one the relay made up. The signature is written
 * when a device registers or joins; a device that paired before attestations
 * existed has none, and a peer that cannot verify a key skips that device
 * when a group key is handed out. Minting a match code to refresh it would
 * open a ten-minute way into the group for no reason, so this route exists:
 * the device names itself with its own JWT, the relay checks the signature
 * against the signing key it already holds, and updates the row. No code is
 * opened and no membership changes.
 */
function attest(ctx: PairContext, request: Request): Response {
  const deviceId = authenticate(ctx, request);
  const body = requireRecord(request.body);
  const kexPub = requireDeviceKey(body, "kex_pub");
  const kexSig = requireKeyAttestation(body, "kex_sig");
  const signPub = deviceSignPub(ctx.db, deviceId);
  if (signPub === undefined) {
    throw new HttpError(404, "unknown device");
  }
  if (!verifyKexAttestation(fromHex(signPub), kexPub, kexSig)) {
    throw new HttpError(400, "kex_sig does not attest kex_pub");
  }
  upsertDevice(
    ctx.db,
    { id: deviceId, signPub, kexPub: hex(kexPub), kexSig: hex(kexSig) },
    ctx.now(),
  );
  return { status: 200, body: { kexPub: hex(kexPub) } };
}

/** `GET /pair/peers` — every device sharing a group with the caller. */
function peers(ctx: PairContext, request: Request): Response {
  const deviceId = authenticate(ctx, request);
  touchDevice(ctx.db, deviceId, ctx.now());
  const rows = ctx.db
    .prepare(
      `SELECT DISTINCT m2.device_id AS device_id, d.name AS name, d.last_seen AS last_seen,
              d.sign_pub AS sign_pub, d.kex_pub AS kex_pub, d.kex_sig AS kex_sig
         FROM member m1
         JOIN member m2 ON m1.group_id = m2.group_id
         JOIN device d ON d.id = m2.device_id
        WHERE m1.device_id = ? AND m1.revoked_at IS NULL
          AND m2.revoked_at IS NULL AND m2.device_id != ?
        ORDER BY d.name IS NULL, d.name, m2.device_id`,
    )
    .all(deviceId, deviceId) as {
    device_id: string;
    name: string | null;
    last_seen: number | null;
    sign_pub: string;
    kex_pub: string;
    kex_sig: string | null;
  }[];

  // The group the key hangs off: the device that opened the group, and the
  // one it was agreed with. Between them the two devices derive the key
  // themselves, so the relay never holds it.
  //
  // A device in more than one group asks for the one it means: answering
  // with the first group alphabetically named the wrong pair for everyone
  // else, and a device that derived a key from the wrong pair ends up
  // holding a key that opens nothing.
  const groups = groupsOf(ctx.db, deviceId).sort();
  const asked = new URLSearchParams(request.query ?? "").get("group");
  const askedGroup = asked === null ? undefined : asked.toLowerCase();
  const first =
    askedGroup !== undefined && groups.includes(askedGroup) ? askedGroup : groups[0];

  return {
    status: 200,
    body: {
      deviceId,
      groups,
      // The groups this device was removed from. Without them a removed
      // device cannot tell "I was removed" from "I was never there": it
      // keeps pushing to a room it is not in, and every answer refuses it.
      revokedGroups: revokedGroupsOf(ctx.db, deviceId),
      keySeed: first === undefined ? null : (groupKeySeed(ctx.db, first) ?? null),
      keyPeer: first === undefined ? null : (groupKeyPeer(ctx.db, first) ?? null),
      peers: rows.map((row) => ({
        deviceId: row.device_id,
        name: row.name,
        lastSeen: row.last_seen,
        signPub: row.sign_pub,
        kexPub: row.kex_pub,
        kexSig: row.kex_sig,
        groups: groupsOf(ctx.db, row.device_id).sort(),
      })),
    },
  };
}

/**
 * `POST /pair/revoke` — remove a device from every shared group.
 *
 * The relay cannot rotate the group key (it never has one); the group's key
 * stays as it is, because everything in the group's rooms is sealed with it
 * and a new key would leave every row written under the old one unreadable
 * for good. The answer names the members that are left, so a caller can see
 * who the group is without it.
 */
function revoke(ctx: PairContext, request: Request): Response {
  const deviceId = authenticate(ctx, request);
  const body = requireRecord(request.body);
  const target = requireString(body, "device_id").toLowerCase();
  if (target === deviceId) {
    throw new HttpError(400, "a device cannot revoke itself");
  }
  if (deviceRow(ctx.db, target) === undefined) {
    throw new HttpError(404, "no such device");
  }

  const groupIds = revokeDevice(ctx.db, deviceId, target, ctx.now());
  if (groupIds.length === 0) {
    throw new HttpError(404, "the device shares no group with you");
  }
  // The revoked device may have been half of the pair that opened the
  // group, so its leaving leaves the group pointing at a device that is
  // not in it any more. The survivor that holds the key then hands it over
  // like any other joiner, instead of the group naming a partner nobody
  // can reach.
  for (const groupId of groupIds) {
    clearStaleGroupKeyPointers(ctx.db, groupId);
  }
  // The removed device's history STAYS in the group: rows are stored per
  // device id, and leaving (whether revoked or on its own) only severs the
  // membership — it is not a delete. A device that joins again finds its own
  // conversations exactly as it left them, and the devices that stay keep
  // whatever they had already downloaded. The relay only stops routing to a
  // device that is no longer a member.
  ctx.onDeviceRemoved?.(target, groupIds);

  const remaining = new Map<
    string,
    { deviceId: string; signPub: string; kexPub: string; kexSig: string | null }
  >();
  for (const groupId of groupIds) {
    for (const member of groupMembers(ctx.db, groupId)) {
      if (member.device_id === target) continue;
      remaining.set(member.device_id, {
        deviceId: member.device_id,
        signPub: member.sign_pub,
        kexPub: member.kex_pub,
        kexSig: member.kex_sig,
      });
    }
  }

  return {
    status: 200,
    body: {
      revoked: target,
      groupIds: groupIds.sort(),
      members: [...remaining.values()].sort((a, b) => a.deviceId.localeCompare(b.deviceId)),
    },
  };
}

/**
 * `POST /pair/leave` — a device removes ITSELF from every group it is in.
 *
 * The symmetric counterpart of `/pair/revoke`: the same membership removal,
 * just initiated by the leaver instead of a peer. `revokeDevice` with the
 * caller as both the requester and the target resolves to every group the
 * device is an active member of, because the join is on the group id alone.
 *
 * Like a revoke, this severs membership and nothing else: the device's rows
 * stay in the group (they are stored per device id, and leaving is not a
 * delete), so a later re-join finds its own conversations as it left them.
 */
function leave(ctx: PairContext, request: Request): Response {
  const deviceId = authenticate(ctx, request);
  const groupIds = revokeDevice(ctx.db, deviceId, deviceId, ctx.now());
  for (const groupId of groupIds) {
    clearStaleGroupKeyPointers(ctx.db, groupId);
  }
  if (groupIds.length > 0) {
    ctx.onDeviceRemoved?.(deviceId, groupIds);
  }
  return {
    status: 200,
    body: { left: deviceId, groupIds: groupIds.sort() },
  };
}

/**
 * `POST /pair/key` — deliver wrapped group keys to members of a group.
 *
 * The body is `{group_id, deliveries: [{device_id, wrapped_key}]}`. The caller
 * must be a live member; each addressee must be one too. The relay stores the
 * ciphertext and hands it over (`GET /pair/keys`); it never holds a key.
 *
 * Only the newest delivery per (device, group) is kept: a member that hands
 * the key over again — because the addressee has not collected it yet, or
 * because the group was re-keyed — replaces the older one instead of piling
 * up rows the addressee would have to choose between.
 */
function deliverKeys(ctx: PairContext, request: Request): Response {
  const deviceId = authenticate(ctx, request);
  const body = requireRecord(request.body);
  const groupId = requireGroupId(body, "group_id");
  if (!isMember(ctx.db, groupId, deviceId)) {
    throw new HttpError(403, "not a member of that group");
  }
  const raw = body.deliveries;
  if (!Array.isArray(raw) || raw.length === 0) {
    throw new HttpError(400, "deliveries is required");
  }
  const now = ctx.now();
  const insert = ctx.db.prepare(
    `INSERT INTO key_delivery(id, device_id, group_id, wrapped_key, created_at)
     VALUES (?, ?, ?, ?, ?)`,
  );
  // The newer delivery replaces the older one: the addressee is meant to end
  // up with the key the group has NOW, not with a choice between two.
  const replace = ctx.db.prepare(
    "DELETE FROM key_delivery WHERE device_id = ? AND group_id = ?",
  );
  const seen = new Set<string>();
  for (const entry of raw) {
    const delivery = requireRecord(entry);
    const target = requireString(delivery, "device_id").toLowerCase();
    if (target === deviceId || seen.has(target)) {
      throw new HttpError(400, "each delivery must name a distinct other member");
    }
    if (deviceRow(ctx.db, target) === undefined || !isMember(ctx.db, groupId, target)) {
      throw new HttpError(404, "the addressee is not a member of that group");
    }
    const wrappedKey = delivery["wrapped_key"];
    if (typeof wrappedKey !== "object" || wrappedKey === null || Array.isArray(wrappedKey)) {
      throw new HttpError(400, "wrapped_key must be an object");
    }
    replace.run(target, groupId);
    insert.run(randomUUID(), target, groupId, JSON.stringify(wrappedKey), now);
    seen.add(target);
  }
  return { status: 204, body: null };
}

/**
 * `GET /pair/keys` — the wrapped keys this device may collect.
 *
 * A delivery stays available until it is replaced by a newer one or expires
 * (an hour old): it is the group's key, not a one-off ticket, and a device
 * that was offline when it was handed over has to be able to pick it up
 * later. The relay still holds only ciphertext — the addressee alone can
 * unwrap it.
 */
const KEY_DELIVERY_TTL_SECS = 60 * 60;

function fetchKeys(ctx: PairContext, request: Request): Response {
  const deviceId = authenticate(ctx, request);
  const now = ctx.now();
  const rows = ctx.db
    .prepare(
      `SELECT id, group_id, wrapped_key, created_at
         FROM key_delivery
        WHERE device_id = ? AND created_at > ?
        ORDER BY created_at ASC`,
    )
    .all(deviceId, now - KEY_DELIVERY_TTL_SECS) as {
    id: string;
    group_id: string;
    wrapped_key: string;
    created_at: number;
  }[];
  // Only a live member may collect a group's key. A revoked device is
  // removed from every room, but its pending deliveries would otherwise sit
  // here for the rest of the hour — and a revoked device that can still
  // fetch one keeps the key it was revoked from. Members that left are
  // swept instead of served.
  const live = rows.filter((row) => isMember(ctx.db, row.group_id, deviceId));
  const liveIds = new Set(live.map((row) => row.id));
  const drop = ctx.db.prepare("DELETE FROM key_delivery WHERE id = ?");
  for (const row of rows) {
    if (!liveIds.has(row.id)) drop.run(row.id);
  }
  // When the device last collected it: bookkeeping, not a one-shot ticket.
  const consume = ctx.db.prepare("UPDATE key_delivery SET consumed_at = ? WHERE id = ?");
  for (const row of live) consume.run(now, row.id);
  ctx.db
    .prepare("DELETE FROM key_delivery WHERE created_at <= ?")
    .run(now - KEY_DELIVERY_TTL_SECS);
  return {
    status: 200,
    body: {
      deliveries: live.map((row) => ({
        groupId: row.group_id,
        wrappedKey: JSON.parse(row.wrapped_key),
        createdAt: row.created_at,
      })),
    },
  };
}

const ROUTES: Record<string, (ctx: PairContext, request: Request) => Response> = {
  "POST /pair/register": register,
  "POST /pair/join": join,
  "GET /pair/peers": peers,
  "POST /pair/name": setName,
  "POST /pair/attest": attest,
  "POST /pair/revoke": revoke,
  "POST /pair/leave": leave,
  "POST /pair/key": deliverKeys,
  "GET /pair/keys": fetchKeys,
};

/** Dispatch a `/pair/*` request. Unknown paths are a 404, not a 500. */
export function handlePairRequest(ctx: PairContext, request: Request): Response {
  const route = ROUTES[`${request.method} ${request.path}`];
  if (route === undefined) {
    return { status: 404, body: { error: `no route for ${request.method} ${request.path}` } };
  }
  try {
    return route(ctx, request);
  } catch (error) {
    if (error instanceof HttpError) {
      return { status: error.status, body: { error: error.message } };
    }
    throw error;
  }
}
