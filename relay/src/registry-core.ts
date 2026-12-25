/**
 * Registry merge core — the pure row/op semantics behind the relay's registry
 * room (docs/registry-sync.md). Ported verbatim from the Workers edge
 * (edge/src/registry-core.ts) so the wire protocol is unchanged; no storage, no
 * sockets. Mirrored 1:1 by crates/doc/src/registry.rs (shared test vectors —
 * keep both in sync).
 *
 * The registry stores CURRENT STATE ONLY: a row is a bag of fields, each field
 * carries the HLC of its last write, and a write applies iff its clock beats
 * the stored one. History is discarded the moment it stops being true — the
 * property that makes the room wedge-proof (nothing grows, nothing replays).
 */

/** Hybrid-logical-clock string: `{ms:013}-{counter:06}-{device}`. Fixed-width
 * zero padding makes lexicographic order = (ms, counter, device) order, and
 * the device suffix makes it total — two distinct writers can never tie. */
export type Hlc = string;

export const encodeHlc = (ms: number, counter: number, device: string): Hlc =>
  `${String(ms).padStart(13, "0")}-${String(counter).padStart(6, "0")}-${device}`;

/** `a` strictly newer than `b` (undefined = never written, loses to any). */
export const hlcNewer = (a: Hlc, b: Hlc | undefined): boolean => b === undefined || a > b;

export type FieldValue = string | number | boolean | null | FieldValue[] | { [k: string]: FieldValue };

export interface Row {
  kind: string;
  id: string;
  /** Server seq of the batch that last touched this row (delta-sync key). */
  seq: number;
  deleted: boolean;
  /** Tombstone clock — an upsert newer than this revives the row. */
  delHlc?: Hlc;
  fields: Record<string, FieldValue>;
  /** Per-field last-write clocks. */
  clocks: Record<string, Hlc>;
}

export type OpKind = "upsert" | "update" | "delete";

export interface Op {
  kind: string;
  id: string;
  op: OpKind;
  /** Field writes; `null` deletes the field (still a clocked write). Absent
   * for `delete` ops. */
  set?: Record<string, FieldValue | null>;
  /** Clock for every write in `set` without an entry in `clocks`. */
  hlc: Hlc;
  /** Per-field clock overrides — used by re-seed pushes to carry a row's
   * ORIGINAL clocks so recovery never coarsens causality. */
  clocks?: Record<string, Hlc>;
}

const ID_RE = /^[A-Za-z0-9_.:@\/-]{1,256}$/;
const KIND_RE = /^[a-z][a-zA-Z0-9]{0,31}$/;
const FIELD_RE = /^[a-zA-Z][a-zA-Z0-9]{0,63}$/;
const HLC_RE = /^\d{13}-\d{6}-[A-Za-z0-9_-]{1,128}$/;
/** Per-op serialized budget — a row is an index entry, never a document. */
export const MAX_OP_BYTES = 16 * 1024;

/** Structural validation for an op arriving off the wire. Returns an error
 * string or null. Merge assumes validated input. */
export const validateOp = (op: Op): string | null => {
  if (!KIND_RE.test(op.kind)) return "bad kind";
  if (!ID_RE.test(op.id)) return "bad id";
  if (op.op !== "upsert" && op.op !== "update" && op.op !== "delete") return "bad op";
  if (!HLC_RE.test(op.hlc)) return "bad hlc";
  if (op.op === "delete") {
    if (op.set !== undefined) return "delete carries set";
  } else {
    if (op.set === undefined || typeof op.set !== "object" || Array.isArray(op.set)) {
      return "missing set";
    }
    for (const key of Object.keys(op.set)) {
      if (!FIELD_RE.test(key)) return `bad field: ${key}`;
    }
  }
  if (op.clocks !== undefined) {
    for (const [key, hlc] of Object.entries(op.clocks)) {
      if (!FIELD_RE.test(key)) return `bad clock field: ${key}`;
      if (!HLC_RE.test(hlc)) return `bad clock: ${key}`;
    }
  }
  if (JSON.stringify(op).length > MAX_OP_BYTES) return "op too large";
  if (op.kind === "sidebarPins") {
    if (op.op === "delete") return "pins use explicit membership, not row deletion";
    for (const [key, value] of Object.entries(op.set ?? {})) {
      if (key === "pinned" && typeof value === "boolean") continue;
      if (key === "orderKey" && typeof value === "string" && value.length <= 8192 && /^[0-9a-f]*[1-9a-f]$/.test(value)) continue;
      return "invalid sidebar pin field";
    }
  }
  if (op.kind === "cloudAgents") {
    // (crates/doc/src/registry/cloud_agents.rs: an agent's choices on Cloud,
    // each a boolean; `null` clears one.)
    for (const [key, value] of Object.entries(op.set ?? {})) {
      if (CLOUD_AGENT_FIELDS.has(key) && (typeof value === "boolean" || value === null)) continue;
      return "invalid cloud agent field";
    }
  }
  return null;
};

/** The choices a `cloudAgents` row holds for its agent on Cloud. */
const CLOUD_AGENT_FIELDS = new Set(["nativeSubagents", "codeMode", "niaMcpOnly"]);

/** The device a row belongs to. `deviceId` is not sealed — the relay routes
 * rows by it — so it survives a tombstone and says who may claim the row
 * back. */
export const ownerOf = (row: Row): string | undefined => {
  const owner = row.fields["deviceId"];
  return typeof owner === "string" && owner.length > 0 ? owner : undefined;
};

export interface ApplyResult {
  /** Undefined only for an `update` op on a missing row (nothing to store). */
  row: Row | undefined;
  changed: boolean;
}

/**
 * Apply one op to a row (absent = undefined). Pure; returns the (possibly new)
 * row and whether anything changed. Callers stamp `row.seq` on change.
 *
 * Rules (docs/registry-sync.md):
 * - field write applies iff clock > stored clock for that field;
 * - `update` never creates or revives a row ("never invent rows");
 * - `upsert` creates, and revives a tombstone iff newer than `delHlc` — or
 *   iff the pusher is the device the row belonged to (`by`): a device that
 *   was removed from the group takes its own rows back when it joins again,
 *   and nobody else can;
 * - `delete` tombstones iff newer than `delHlc`, clearing fields/clocks but
 *   keeping the row's owner, so a tombstone still says whose row this was;
 * - re-applying any op is a no-op (strict `>`), so re-pushes are idempotent.
 */
export const applyOp = (row: Row | undefined, op: Op, by?: string): ApplyResult => {
  const clockFor = (field: string): Hlc => op.clocks?.[field] ?? op.hlc;

  if (op.op === "delete") {
    if (row === undefined) {
      // Tombstone-on-missing guards against a late create racing the delete.
      return {
        row: { kind: op.kind, id: op.id, seq: 0, deleted: true, delHlc: op.hlc, fields: {}, clocks: {} },
        changed: true
      };
    }
    if (row.deleted ? hlcNewer(op.hlc, row.delHlc) : hlcNewer(op.hlc, maxClock(row))) {
      // The owner is routing information, not content: it stays, so the
      // tombstone still says whose row this was.
      const owner = ownerOf(row);
      return {
        row: {
          ...row,
          deleted: true,
          delHlc: op.hlc,
          fields: owner === undefined ? {} : { deviceId: owner },
          clocks: {}
        },
        changed: true
      };
    }
    return { row, changed: false };
  }

  let base: Row;
  if (row === undefined) {
    if (op.op === "update") return { row: undefined, changed: false };
    base = { kind: op.kind, id: op.id, seq: 0, deleted: false, fields: {}, clocks: {} };
  } else if (row.deleted) {
    if (op.op === "update") return { row, changed: false };
    // A tombstone is lifted by a newer write — or by the device the row
    // belonged to, pushing it again: a device that was removed from the
    // group and joins it back takes its own rows with it.
    const owner = ownerOf(row);
    const claims = by !== undefined && owner !== undefined && owner === by;
    if (!claims && !hlcNewer(op.hlc, row.delHlc)) return { row, changed: false };
    // Revival: the tombstone loses wholesale; the upsert's fields are the row.
    base = {
      kind: row.kind,
      id: row.id,
      seq: row.seq,
      deleted: false,
      delHlc: row.delHlc,
      fields: owner === undefined ? {} : { deviceId: owner },
      clocks: {}
    };
  } else {
    base = row;
  }

  let changed = row === undefined || (row.deleted && !base.deleted);
  let fields = base.fields;
  let clocks = base.clocks;
  for (const [key, value] of Object.entries(op.set ?? {})) {
    const clock = clockFor(key);
    if (!hlcNewer(clock, clocks[key])) continue;
    if (fields === base.fields) {
      fields = { ...base.fields };
      clocks = { ...base.clocks };
    }
    if (value === null) delete fields[key];
    else fields[key] = value;
    clocks[key] = clock;
    changed = true;
  }
  if (!changed) return { row: base, changed: false };
  return { row: { ...base, deleted: false, fields, clocks }, changed: true };
};

/** The newest clock anywhere on a live row (delete-vs-live comparison base):
 * a delete only wins over a row it is causally newer than. */
export const maxClock = (row: Row): Hlc | undefined => {
  let max: Hlc | undefined = row.delHlc;
  for (const clock of Object.values(row.clocks)) {
    if (max === undefined || clock > max) max = clock;
  }
  return max;
};

/** A row as re-seed ops (server-behind-client recovery): one upsert carrying
 * the row's original per-field clocks, or a delete for tombstones. */
export const rowToSeedOp = (row: Row): Op => {
  if (row.deleted) {
    return { kind: row.kind, id: row.id, op: "delete", hlc: row.delHlc ?? encodeHlc(0, 0, "seed") };
  }
  const max = maxClock(row) ?? encodeHlc(0, 0, "seed");
  return {
    kind: row.kind,
    id: row.id,
    op: "upsert",
    set: { ...row.fields },
    hlc: max,
    clocks: { ...row.clocks }
  };
};

// ── content digest (mirrors crates/doc/src/registry.rs `digest_rows`) ────────

/** Whether a field of a kind is user content, not routing metadata.
 *
 * Mirrors `private_field` in `crates/doc/src/registry.rs`. The relay never
 * reads the value (it merges whatever the clients send), but it needs the
 * LIST to compute `digestV2`: a client keeps these values as plaintext on
 * its own disk while the relay holds their sealed envelopes, so the two
 * sides can only agree on a digest that leaves the values out. */
export function privateField(kind: string, field: string): boolean {
  switch (kind) {
    case "chats":
      return (
        field === "title" ||
        field === "cwd" ||
        field === "branch" ||
        field === "lastMessagePreview" ||
        field === "harnessSessionId" ||
        field === "harnessSessionCwd" ||
        field === "sourceContext" ||
        field === "checkoutId" ||
        field === "config"
      );
    case "spaces":
      return field === "path" || field === "name" || field === "githubRepo";
    case "sessions":
      return field === "backgroundTasks" || field === "waiting";
    case "bots":
      return field === "name" || field === "soulSummary" || field === "projects" || field === "avatar";
    case "botTickets":
      return field === "title" || field === "alias";
    default:
      return false;
  }
}

/** FNV-1a over a canonical, length-prefixed encoding of the row table.
 *
 * The relay sends this on `state` and `probe-ok`; a client that computes a
 * different value for the same seq missed an update the cursor claimed to
 * cover, and answers by asking for a full hello. `seq` is deliberately
 * excluded (it names the batch, not the content). */
export function digestRows(rows: Iterable<Row>): string {
  return digestRowsWith(rows, false);
}

/** The digest a plaintext-replica client can agree on: private field values
 * are excluded (their names and clocks still count), so a client that stores
 * user content as plaintext and a relay that stores it sealed hash alike.
 * Sent as `digestV2`; an older client ignores it. */
export function digestRowsPublic(rows: Iterable<Row>): string {
  return digestRowsWith(rows, true);
}

function digestRowsWith(rows: Iterable<Row>, skipPrivateValues: boolean): string {
  const OFFSET = 0xcbf29ce484222325n;
  const PRIME = 0x100000001b3n;
  const MASK = 0xffffffffffffffffn;
  const encoder = new TextEncoder();
  let hash = OFFSET;
  const feed = (bytes: Uint8Array): void => {
    for (const byte of bytes) {
      hash ^= BigInt(byte);
      hash = (hash * PRIME) & MASK;
    }
  };
  const feedU64 = (value: number): void => {
    const bytes = new Uint8Array(8);
    let rest = BigInt(value);
    for (let i = 0; i < 8; i += 1) {
      bytes[i] = Number(rest & 0xffn);
      rest >>= 8n;
    }
    feed(bytes);
  };
  const feedStr = (value: string): void => {
    const bytes = encoder.encode(value);
    feedU64(bytes.length);
    feed(bytes);
  };
  const feedValue = (value: unknown): void => {
    if (value === null || value === undefined) {
      feed(encoder.encode("n"));
    } else if (typeof value === "boolean") {
      feed(encoder.encode(value ? "b1" : "b0"));
    } else if (typeof value === "number") {
      feed(encoder.encode("d"));
      feedStr(JSON.stringify(value) ?? "");
    } else if (typeof value === "string") {
      feed(encoder.encode("s"));
      feedStr(value);
    } else if (Array.isArray(value)) {
      feed(encoder.encode("a"));
      feedU64(value.length);
      for (const item of value) feedValue(item);
    } else {
      const entries = Object.entries(value as Record<string, unknown>).sort(([a], [b]) =>
        a < b ? -1 : a > b ? 1 : 0,
      );
      feed(encoder.encode("o"));
      feedU64(entries.length);
      for (const [key, item] of entries) {
        feedStr(key);
        feedValue(item);
      }
    }
  };

  const sorted = [...rows].sort((a, b) => {
    if (a.kind !== b.kind) return a.kind < b.kind ? -1 : 1;
    return a.id < b.id ? -1 : a.id > b.id ? 1 : 0;
  });
  for (const row of sorted) {
    feed(encoder.encode("r"));
    feedStr(row.kind);
    feedStr(row.id);
    feed(encoder.encode(row.deleted ? "1" : "0"));
    feedStr(row.delHlc ?? "");
    const fields = Object.entries(row.fields).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
    feedU64(fields.length);
    for (const [key, value] of fields) {
      feedStr(key);
      if (skipPrivateValues && privateField(row.kind, key)) {
        feed(encoder.encode("p"));
      } else {
        feedValue(value);
      }
    }
    const clocks = Object.entries(row.clocks).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
    feedU64(clocks.length);
    for (const [key, clock] of clocks) {
      feedStr(key);
      feedStr(clock);
    }
  }
  return hash.toString(16).padStart(16, "0");
}

/** The host device of a live row, if it names one. */
const hostOf = (row: Row | undefined): string | undefined => {
  if (!row || row.deleted) return undefined;
  const host = row.fields.deviceId;
  return typeof host === "string" ? host : undefined;
};

/** The chat's parent chat id, if it records one. */
export const parentOf = (row: Row | undefined): string | undefined => {
  if (!row || row.deleted || row.kind !== "chats") return undefined;
  const parent = row.fields.parentChatId;
  return typeof parent === "string" && parent !== "" ? parent : undefined;
};

/** The chat's host device, for the registry's `/chat-host`. */
export const chatHost = (row: Row | undefined): string | undefined =>
  row?.kind === "chats" ? hostOf(row) : undefined;
