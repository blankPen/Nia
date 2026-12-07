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
  groupKeyPeer,
  groupKeySeed,
  groupMembers,
  groupsOf,
  isMember,
  mergeGroups,
  revokeDevice,
  setGroupKeyPeer,
  setGroupKeySeed,
  sharedGroup,
  touchDevice,
  upsertDevice,
} from "./db.ts";
import { randomUUID } from "node:crypto";

/** The relay's audience claim; clients sign `aud = "relay"`. */
export const RELAY_AUDIENCE = "relay";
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
 * Find the code a typed one names.
 *
 * The relay stores the stretched code, not the code, so the only way to
 * recognise one is to stretch the typed code with each open row's salt and
 * compare. That is deliberately slow: a million-digit space is small enough
 * to enumerate, and this is what makes enumerating it expensive.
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
    const verifier = matchCodeVerifier(code, salt).toString("hex");
    if (verifier === row.verifier) return row;
  }
  throw new HttpError(404, "that match code is not one of ours");
}

/**
 * `POST /pair/register` — a device opens a group with a match code.
 *
 * The relay keeps the code stretched, so it can recognise a typed code
 * later without ever holding one. The group key is agreed with X25519
 * between the two devices, so this leaves the relay unable to read the
 * group it is opening.
 */
function register(ctx: PairContext, request: Request): Response {
  const body = requireRecord(request.body);
  const verifier = requireString(body, "verifier").toLowerCase();
  const salt = requireString(body, "salt").toLowerCase();
  const groupId = requireGroupId(body, "group_id");
  const signPub = requireDeviceKey(body, "sign_pub");
  const kexPub = requireDeviceKey(body, "kex_pub");
  const name = typeof body.name === "string" ? body.name : null;
  const now = ctx.now();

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

  upsertDevice(ctx.db, { id: deviceId.toLowerCase(), signPub: hex(signPub), kexPub: hex(kexPub), name }, now);
  ensureGroup(ctx.db, groupId, now);
  addMember(ctx.db, groupId, deviceId.toLowerCase(), now);
  // The group's key hangs off this device: it is the one the first joiner
  // agrees it with.
  setGroupKeySeed(ctx.db, groupId, deviceId.toLowerCase());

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
      peerKexPub: null,
      peerDeviceId: null,
      needsKey: true,
      expiresAt: row.expires_at,
    },
  };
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
  const name = typeof body.name === "string" ? body.name : null;
  const now = ctx.now();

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

  limiterFor(ctx).check(`device:${claimerId}`, now);
  // Device ids are free to mint, so the peer address is a second budget: one
  // host cannot spray codes by inventing identities.
  if (request.remote !== undefined) {
    limiterFor(ctx).check(`ip:${request.remote}`, now);
  }

  upsertDevice(ctx.db, { id: claimerId, signPub: hex(claimerSign), kexPub: hex(claimerKex), name }, now);
  ctx.db
    .prepare("UPDATE pair_code SET used_at = ?, used_by = ? WHERE verifier = ?")
    .run(now, claimerId, row.verifier);

  // Star membership: the joiner's own groups collapse into the one the code
  // names, so both sides end up in one group.
  const groupId = mergeGroups(ctx.db, [claimerId, row.device_id], row.group_id, now);
  ensureGroup(ctx.db, groupId, now);
  addMember(ctx.db, groupId, claimerId, now);
  addMember(ctx.db, groupId, row.device_id, now);

  // The group's key is X25519 over one pair. The first joiner agrees it with
  // the device that opened the group, and the relay says who that is, so
  // neither side has to meet. A device that joins later cannot agree it —
  // the key already exists — so a member hands it over instead.
  const peer = groupKeyPeer(ctx.db, groupId);
  if (peer === undefined) {
    setGroupKeyPeer(ctx.db, groupId, claimerId);
    // The merge may have moved the group; the key still hangs off the device
    // that opened it.
    setGroupKeySeed(ctx.db, groupId, row.device_id);
    const seedRow = deviceRow(ctx.db, row.device_id);
    return {
      status: 200,
      body: {
        groupId,
        peerKexPub: seedRow?.kex_pub ?? row.kex_pub,
        peerDeviceId: row.device_id,
        needsKey: false,
        expiresAt: row.expires_at,
      },
    };
  }

  return {
    status: 200,
    body: {
      groupId,
      peerKexPub: null,
      peerDeviceId: null,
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

/** `GET /pair/peers` — every device sharing a group with the caller. */
function peers(ctx: PairContext, request: Request): Response {
  const deviceId = authenticate(ctx, request);
  touchDevice(ctx.db, deviceId, ctx.now());
  const rows = ctx.db
    .prepare(
      `SELECT DISTINCT m2.device_id AS device_id, d.name AS name, d.last_seen AS last_seen,
              d.kex_pub AS kex_pub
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
    kex_pub: string;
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
      keySeed: first === undefined ? null : (groupKeySeed(ctx.db, first) ?? null),
      keyPeer: first === undefined ? null : (groupKeyPeer(ctx.db, first) ?? null),
      peers: rows.map((row) => ({
        deviceId: row.device_id,
        name: row.name,
        lastSeen: row.last_seen,
        kexPub: row.kex_pub,
        groups: groupsOf(ctx.db, row.device_id).sort(),
      })),
    },
  };
}

/**
 * `POST /pair/revoke` — remove a device from every shared group.
 *
 * The relay cannot rotate the group key (it never has one); it answers with
 * the remaining members so the caller wraps the new key to each of them.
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

  const remaining = new Map<string, { deviceId: string; kexPub: string }>();
  for (const groupId of groupIds) {
    for (const member of groupMembers(ctx.db, groupId)) {
      if (member.device_id === target) continue;
      remaining.set(member.device_id, { deviceId: member.device_id, kexPub: member.kex_pub });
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
  // When the device last collected it: bookkeeping, not a one-shot ticket.
  const consume = ctx.db.prepare("UPDATE key_delivery SET consumed_at = ? WHERE id = ?");
  for (const row of rows) consume.run(now, row.id);
  ctx.db
    .prepare("DELETE FROM key_delivery WHERE created_at <= ?")
    .run(now - KEY_DELIVERY_TTL_SECS);
  return {
    status: 200,
    body: {
      deliveries: rows.map((row) => ({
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
  "POST /pair/revoke": revoke,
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
