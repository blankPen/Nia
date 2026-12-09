// The self-hosted relay: one Node process. HTTP for pairing, WebSocket rooms
// for sync (docs/plans/2026-12-02-device-pairing.md).
//
// Identity is pairing-only. The relay carries ciphertext and membership; it
// never holds a private key or a group key.

import {
  createServer as createHttpServer,
  type IncomingMessage,
  type Server,
  type ServerResponse,
} from "node:http";
import { createHash, randomUUID, timingSafeEqual } from "node:crypto";
import type { Duplex } from "node:stream";
import type { DatabaseSync } from "node:sqlite";
import { deviceRow, isMember, openDatabase, sharedGroup, touchDevice } from "./db.ts";
import { BadChatId, DeviceHub, mayReach } from "./device-room.ts";
import { authorizeChat, ChatHub, handleChatRequest, type ChatReply } from "./chat-room.ts";
import { bearerToken, verifyDeviceJwt } from "./device-auth.ts";
import { loadPepper } from "./pair-code.ts";
import { handlePairRequest, RELAY_AUDIENCE, type PairContext, type Request, type Response } from "./pair-routes.ts";
import { RegistryHub, RegistryStore } from "./registry-room.ts";
import { acceptWebSocket } from "./ws.ts";
import { packageVersion } from "./version.ts";

export interface RelayOptions {
  /** SQLite path, or ":memory:" (tests). */
  database?: string;
  /** Mounted database handle (tests share one). */
  db?: DatabaseSync;
  /**
   * The pepper that keys the stored match-code verifiers.
   *
   * Left unset, it comes from `NIA_RELAY_PEPPER` or from a file next to
   * the database (`<database>.pepper`, made on first run). Whichever it
   * is, it is the one secret this relay keeps: a database without it holds
   * no way to check a guess, so a six-digit match code cannot be enumerated
   * out of a leak. Back the pepper up apart from the database.
   */
  pepper?: Buffer;
  /** Clock override for tests. */
  now?: () => number;
  claimRateLimit?: { max: number; windowSecs: number };
  /**
   * Read the client address from `X-Forwarded-For` instead of the socket.
   *
   * The pairing throttle is per client address, and behind the reverse
   * proxy DEPLOY.md recommends every client shares localhost: without this
   * the whole relay gets one bucket. Off by default because a direct
   * caller can forge the header (the env var `NIA_RELAY_TRUST_PROXY=1`
   * turns it on for a proxied deployment).
   */
  trustProxy?: boolean;
  /**
   * Bearer token that /metrics requires, when set.
   *
   * The counters themselves are content-free — how many devices, chats and
   * rows — but they are still the size of a deployment, and a public relay
   * hands that to anyone who asks. Setting `NIA_RELAY_METRICS_TOKEN` puts a
   * token in front of them; leaving it unset keeps the route open, which is
   * what a relay on a private network wants.
   */
  metricsToken?: string;
}

export interface Relay {
  server: Server;
  db: DatabaseSync;
  /** Bind an ephemeral port and return the base URL. */
  listen(port?: number, host?: string): Promise<string>;
  close(): Promise<void>;
}

const MAX_BODY_BYTES = 64 * 1024;
/**
 * The registry's push body gets its own cap: it carries a batch of rows
 * (a full re-seed of a busy workspace is ~100 KB), and the 64 KB cap made
 * every such push fail — which wedged the client's queue, because it
 * retried the same oversized batch forever.
 */
const MAX_REGISTRY_BODY_BYTES = 8 * 1024 * 1024;

/** A body over the cap: the client can see this and split its payload. */
class BodyTooLargeError extends Error {
  constructor() {
    super("request body too large");
    this.name = "BodyTooLargeError";
  }
}

/**
 * Read a JSON request body under a byte cap.
 *
 * The cap is a memory guard, not a protocol rule, so a body over it is
 * refused with 413 — the client can see why, and split what it sends. It
 * used to be refused by killing the socket, which the client cannot tell
 * from a network failure: it retried the same payload forever, and the
 * queue behind it never moved.
 */
function readBody(
  request: IncomingMessage,
  limit: number = MAX_BODY_BYTES,
): Promise<unknown> {
  return new Promise((resolve, reject) => {
    const chunks: Buffer[] = [];
    let size = 0;
    let tooLarge = false;
    request.on("data", (chunk: Buffer) => {
      size += chunk.length;
      if (size > limit) {
        // Keep draining (the socket has to be read to answer cleanly) but
        // stop keeping the bytes.
        tooLarge = true;
        chunks.length = 0;
        if (size > limit * 8) {
          // Far past the cap: this is not a client that stops on its own.
          // Drop the connection instead of draining it.
          request.destroy();
        }
        return;
      }
      chunks.push(chunk);
    });
    request.on("end", () => {
      if (tooLarge) {
        reject(new BodyTooLargeError());
        return;
      }
      const text = Buffer.concat(chunks).toString("utf8");
      if (text.trim().length === 0) {
        resolve(undefined);
        return;
      }
      try {
        resolve(JSON.parse(text));
      } catch {
        reject(new Error("request body is not JSON"));
      }
    });
    request.on("error", reject);
  });
}

/** Answer a body that could not be read: 413 for "too large", 400 else. */
function sendBodyError(response: ServerResponse, error: unknown): void {
  if (error instanceof BodyTooLargeError) {
    send(response, 413, { error: error.message });
    return;
  }
  send(response, 400, { error: (error as Error).message });
}

function send(response: ServerResponse, status: number, body: unknown): void {
  if (status === 204 || body === null || body === undefined) {
    response.writeHead(status, { "content-length": "0" });
    response.end();
    return;
  }
  const payload = Buffer.from(JSON.stringify(body), "utf8");
  response.writeHead(status, {
    "content-type": "application/json; charset=utf-8",
    "content-length": String(payload.length),
  });
  response.end(payload);
}

function headersOf(request: IncomingMessage): Record<string, string | undefined> {
  const headers: Record<string, string | undefined> = {};
  for (const [key, value] of Object.entries(request.headers)) {
    headers[key] = Array.isArray(value) ? value[0] : value;
  }
  return headers;
}

/**
 * Compare two secrets without letting the answer leak through timing.
 *
 * Both sides are hashed first, so a secret of a different length is compared
 * in the same time as one of the same length.
 */
function sameSecret(a: string, b: string): boolean {
  const left = createHash("sha256").update(a).digest();
  const right = createHash("sha256").update(b).digest();
  return timingSafeEqual(left, right);
}

/** The address the pairing throttle keys on; see `RelayOptions.trustProxy`. */
function clientAddress(request: IncomingMessage, trustProxy: boolean): string | undefined {
  const socket = request.socket.remoteAddress ?? undefined;
  if (!trustProxy) return socket;
  const forwarded = request.headers["x-forwarded-for"];
  const value = Array.isArray(forwarded) ? forwarded[0] : forwarded;
  if (typeof value !== "string") return socket;
  const first = value.split(",")[0]?.trim();
  return first !== undefined && first.length > 0 ? first : socket;
}

/** A `{group}` path segment, or null when it is not a group id. */
function groupFromPath(path: string, prefix: string, suffix: string): string | null {
  if (!path.startsWith(prefix) || !path.endsWith(suffix)) return null;
  const middle = path.slice(prefix.length, path.length - suffix.length);
  if (middle.includes("/")) return null;
  const decoded = decodeURIComponent(middle);
  return /^[0-9a-fA-F]{32}$/.test(decoded) ? decoded.toLowerCase() : null;
}

interface DevicePath {
  deviceId: string;
  /** Whatever follows `/device/{deviceId}/`. */
  rest: string;
}

/** A `/device/{deviceId}/…` path, or null when it is not one. */
function deviceFromPath(path: string): DevicePath | null {
  if (!path.startsWith("/device/")) return null;
  const tail = path.slice("/device/".length);
  const slash = tail.indexOf("/");
  const raw = slash === -1 ? tail : tail.slice(0, slash);
  let deviceId: string;
  try {
    deviceId = decodeURIComponent(raw);
  } catch {
    return null;
  }
  if (!/^[A-Za-z0-9_-]{1,128}$/.test(deviceId)) return null;
  return { deviceId, rest: slash === -1 ? "" : tail.slice(slash + 1) };
}

interface ChatPath {
  chatId: string;
  /** Whatever follows `/chat2/{chatId}`, starting with `/` (or ""). */
  route: string;
}

/** A `/chat2/{chatId}/…` path, or null when it is not one. */
function chatFromPath(path: string): ChatPath | null {
  if (!path.startsWith("/chat2/")) return null;
  const tail = path.slice("/chat2/".length);
  const slash = tail.indexOf("/");
  const raw = slash === -1 ? tail : tail.slice(0, slash);
  let chatId: string;
  try {
    chatId = decodeURIComponent(raw);
  } catch {
    return null;
  }
  if (!/^[A-Za-z0-9_-]{1,128}$/.test(chatId)) return null;
  return { chatId, route: slash === -1 ? "" : tail.slice(slash) };
}

/** Write a chat reply: a Buffer verbatim, an object as JSON, nothing as empty. */
function reply(response: ServerResponse, result: ChatReply): void {
  const headers: Record<string, string> = { ...(result.headers ?? {}) };
  if (result.body === undefined || result.body === null) {
    response.writeHead(result.status, { ...headers, "content-length": "0" });
    response.end();
    return;
  }
  if (Buffer.isBuffer(result.body)) {
    headers["content-length"] = String(result.body.length);
    response.writeHead(result.status, headers);
    response.end(result.body);
    return;
  }
  send(response, result.status, result.body);
}

export function createRelay(options: RelayOptions = {}): Relay {
  const database = options.database ?? ":memory:";
  const db = options.db ?? openDatabase(database);
  const nowFn = options.now ?? (() => Math.floor(Date.now() / 1000));
  const trustProxy = options.trustProxy ?? process.env.NIA_RELAY_TRUST_PROXY === "1";
  const metricsToken =
    options.metricsToken ?? process.env.NIA_RELAY_METRICS_TOKEN ?? undefined;
  // The pepper keys the stored match-code verifiers, and is the one secret
  // this relay keeps: without it a stolen database cannot be used to check
  // a guess. It lives in the environment, or in a file beside the database
  // that a backup of the data directory would otherwise sweep up. A relay
  // mounted on a database handle whose path it was not told gets a fresh
  // pepper per process, so its codes do not survive a restart.
  const pepperFile =
    options.pepper === undefined &&
    (process.env.NIA_RELAY_PEPPER ?? "").trim() === "" &&
    options.database !== undefined &&
    options.database !== ":memory:"
      ? `${options.database}.pepper`
      : undefined;
  const { pepper, file } = loadPepper({ pepper: options.pepper, file: pepperFile });
  if (file !== undefined) {
    console.warn(
      `[relay] the match-code pepper is in ${file} — back it up apart from the database, or the database is worth as much as the codes it holds`,
    );
  }
  const hub = new RegistryHub(db);
  const devices = new DeviceHub(db);
  const chats = new ChatHub(db);
  const ctx: PairContext = {
    db,
    now: nowFn,
    claimRateLimit: options.claimRateLimit,
    pepper,
    // A device that is removed from a group loses its sockets with it: the
    // relay decides who may reach which room, so it is the one that has to
    // cut a removed device loose.
    onDeviceRemoved: (deviceId, groupIds) => {
      devices.dropDevice(deviceId);
      hub.dropDevice(groupIds, deviceId);
      chats.dropDevice(deviceId);
    },
    // A device that joins a group again brings its own rows back from the
    // tombstone: the group has to hear about it, or it keeps listing a
    // machine's work as gone.
    onRowsRevived: (groupId, rows) => {
      if (rows.length === 0) return;
      hub.broadcastRows(groupId, new RegistryStore(db, groupId).seq(), rows);
    },
    // A device that is removed from a group takes its work out of the
    // group's list: the rows are tombstoned, and the devices that stay hear
    // about it from the room.
    onRowsRevoked: (groupId, rows) => {
      if (rows.length === 0) return;
      hub.broadcastRows(groupId, new RegistryStore(db, groupId).seq(), rows);
    },
  };

  /**
   * Authenticate a device from a bearer header or a `?token=` query.
   *
   * The query form exists for the socket upgrade, which a browser cannot
   * give headers to. An ordinary HTTP request has no such excuse, and a
   * token in a URL lands in reverse-proxy access logs, so HTTP routes take
   * the header only.
   */
  function authenticate(
    request: IncomingMessage,
    url: URL,
    allowQueryToken = false,
  ): string | null {
    const headers = headersOf(request);
    const token =
      bearerToken(headers) ?? (allowQueryToken ? url.searchParams.get("token") : null);
    if (token === null) return null;
    try {
      return verifyDeviceJwt(
        token,
        (deviceId) => {
          const row = db.prepare("SELECT sign_pub FROM device WHERE id = ?").get(deviceId) as
            | { sign_pub: string }
            | undefined;
          return row?.sign_pub;
        },
        RELAY_AUDIENCE,
        nowFn(),
      );
    } catch {
      return null;
    }
  }

  const server = createHttpServer(async (request, response) => {
    const url = new URL(request.url ?? "/", "http://relay.invalid");
    const path = url.pathname;

    try {
      if (path === "/health") {
        // The version says which build answers, so an upgrade (or a failed
        // one) can be seen from outside — the pairing protocol's rules
        // changed across releases, and a stale relay is the likely cause
        // when a new client cannot pair.
        send(response, 200, { ok: true, service: "nia-relay", version: packageVersion() });
        return;
      }
      if (path === "/metrics") {
        // Aggregate, content-free operational counters. Same trust level as
        // /health: no ids, no payloads, no tokens — unless the operator put
        // a token in front of them.
        if (metricsToken !== undefined && metricsToken !== "") {
          const presented = bearerToken(headersOf(request));
          if (presented === null || !sameSecret(presented, metricsToken)) {
            send(response, 401, { error: "missing or invalid metrics token" });
            return;
          }
        }
        const count = (sql: string): number => {
          const row = db.prepare(sql).get() as { n: number } | undefined;
          return row?.n ?? 0;
        };
        send(response, 200, {
          ok: true,
          service: "nia-relay",
          devices: count("SELECT COUNT(*) AS n FROM device"),
          groups: count("SELECT COUNT(*) AS n FROM grp"),
          members: count("SELECT COUNT(*) AS n FROM member"),
          registryRows: count("SELECT COUNT(*) AS n FROM registry_row"),
          registrySeq: count("SELECT COALESCE(SUM(seq), 0) AS n FROM registry_meta"),
          chats: count("SELECT COUNT(*) AS n FROM chat_room"),
          chatRows: count("SELECT COUNT(*) AS n FROM chat_row"),
          chatRowBytes: count("SELECT COALESCE(SUM(length(body)), 0) AS n FROM chat_row"),
          checkpoints: count(
            "SELECT COUNT(*) AS n FROM chat_blob WHERE name = 'checkpoint'",
          ),
        });
        return;
      }
      if (path.startsWith("/pair/")) {
        if (request.method === "OPTIONS") {
          send(response, 204, null);
          return;
        }
        let body: unknown;
        try {
          body = await readBody(request);
        } catch (error) {
          sendBodyError(response, error);
          return;
        }
        const result: Response = handlePairRequest(ctx, {
          method: request.method ?? "GET",
          path,
          headers: headersOf(request),
          body,
          remote: clientAddress(request, trustProxy),
          query: url.search,
        });
        send(response, result.status, result.body);
        return;
      }

      const rowsGroup =
        groupFromPath(path, "/registry/", "/rows") ?? groupFromPath(path, "/registry/", "/push");
      const wantsRows = path.endsWith("/rows");
      if (rowsGroup !== null) {
        const deviceId = authenticate(request, url);
        if (deviceId === null) {
          send(response, 401, { error: "missing or invalid device token" });
          return;
        }
        if (!isMember(db, rowsGroup, deviceId)) {
          send(response, 403, { error: "not a member of this group" });
          return;
        }
        const store = new RegistryStore(db, rowsGroup);
        const since = Number(url.searchParams.get("since") ?? "0");
        const cursor = Number.isFinite(since) && since >= 0 ? since : 0;
        if (request.method === "GET" && wantsRows) {
          // The WS hello's exact delta answer, as JSON: `full` says the rows
          // are the whole state (the client's cursor is behind the room's, or
          // ahead of it — the room lost state), not a delta from it. Without
          // it the client's pull body cannot be read at all (it requires the
          // field), and the HTTPS fallback — the only way a device learns
          // about another's rows while its socket is down — was dead.
          const seq = store.seq();
          const gcFloor = store.gcFloor();
          // `since=0` is the client asking for the whole table (its repair
          // path zeroes its cursor): answer it as full state so local-only
          // rows re-seed, exactly as the WS hello does.
          const full = cursor === 0 || cursor < gcFloor || cursor > seq;
          send(response, 200, {
            seq,
            gcFloor,
            full,
            digest: hub.digest(rowsGroup, store),
            digestV2: hub.digestPublic(rowsGroup, store),
            rows: store.rowsSince(cursor),
            presence: Object.fromEntries(hub.presenceOf(rowsGroup)),
          });
          return;
        }
        if (request.method === "POST") {
          let body: unknown;
          try {
            body = await readBody(request, MAX_REGISTRY_BODY_BYTES);
          } catch (error) {
            sendBodyError(response, error);
            return;
          }
          const outcome = store.applyPushBatch(
            (body ?? {}) as Record<string, unknown>,
            deviceId,
          );
          if (!outcome.ok) {
            send(response, 400, { error: outcome.message, code: outcome.code });
            return;
          }
          const rows = outcome.applied > 0 ? store.rowsSince(outcome.seq - 1) : [];
          if (outcome.applied > 0) hub.invalidateDigest(rowsGroup);
          hub.broadcastRows(rowsGroup, outcome.seq, rows);
          send(response, 200, {
            batch: outcome.batch,
            seq: outcome.seq,
            applied: outcome.applied,
            missing: outcome.missing,
          });
          return;
        }
        send(response, 405, { error: "method not allowed" });
        return;
      }

      const device = deviceFromPath(path);
      if (device !== null) {
        const caller = authenticate(request, url);
        if (caller === null) {
          send(response, 401, { error: "missing or invalid device token" });
          return;
        }
        const target = device.deviceId;
        if (deviceRow(db, target) === undefined) {
          send(response, 404, { error: "unknown device" });
          return;
        }
        const isSelf = caller === target;
        if (!isSelf && sharedGroup(db, caller, target) === undefined) {
          send(response, 403, { error: "not paired with this device" });
          return;
        }
        touchDevice(db, caller, nowFn());

        // Host-published JSON slots (repos/branches snapshot; capability
        // metadata) used to live here: a device POSTed them and every paired
        // device read them back. Nothing writes them, and the relay would
        // have kept them in the clear — a plaintext copy of a machine's
        // repositories, sitting on the relay. The route is gone: a device
        // room says what it has over its socket, sealed with the group key.

        if (device.rest === "status" && request.method === "GET") {
          send(response, 200, devices.status(target));
          return;
        }

        // Pairing made membership the claim: a room's device exists as soon
        // as it has paired. Kept for wire parity with the Workers room — a
        // session device no longer needs a first-join owner write.
        if (device.rest === "claim" && request.method === "POST") {
          if (!isSelf) {
            send(response, 403, { error: "only this device may claim its room" });
            return;
          }
          send(response, 200, { ok: true });
          return;
        }

        // Durable command nudge: "chat X has pending commands — open its doc
        // and drain". The payload is only a chat id; the host validates it
        // against its own doc before executing anything.
        if (device.rest === "nudge" && request.method === "POST") {
          let body: unknown;
          try {
            body = await readBody(request);
          } catch (error) {
            sendBodyError(response, error);
            return;
          }
          const chatId = (body as { chatId?: unknown } | undefined)?.chatId;
          if (typeof chatId !== "string") {
            send(response, 400, { error: "bad_chat_id" });
            return;
          }
          try {
            const queued = devices.nudge(target, chatId);
            if (!queued) {
              send(response, 503, { error: "nudge_queue_full", retryable: true });
              return;
            }
            send(response, 200, {
              delivered: devices.status(target).hostConnected,
              queued: true,
            });
          } catch (error) {
            if (error instanceof BadChatId) {
              send(response, 400, { error: "bad_chat_id" });
              return;
            }
            throw error;
          }
          return;
        }

        send(response, 404, { error: "not found" });
        return;
      }

      const chat = chatFromPath(path);
      if (chat !== null) {
        const caller = authenticate(request, url);
        if (caller === null) {
          send(response, 401, { error: "missing or invalid device token" });
          return;
        }
        const group = authorizeChat(db, chat.chatId, caller, nowFn());
        if (group === undefined) {
          send(response, 403, { error: "not paired with this chat" });
          return;
        }
        touchDevice(db, caller, nowFn());
        const result = await handleChatRequest(
          { db, hub: chats, now: nowFn },
          request,
          url,
          chat.chatId,
          chat.route,
          caller,
        );
        reply(response, result);
        return;
      }

      send(response, 404, { error: "not found" });
    } catch (error) {
      console.error("[relay] unhandled request failure", error);
      send(response, 500, { error: "internal error" });
    }
  });

  // Keep idle keep-alive connections open longer than the clients drop them
  // (the Rust client's `pool_idle_timeout` is 30s, `crates/client/src/auth.rs`).
  // Node's default is 5s, so a client holding a connection for longer reused
  // one the relay had already closed: the request then died on the wire even
  // though the relay was healthy, which pairing reported as "unreachable".
  // `headersTimeout` must stay above `keepAliveTimeout` (Node enforces it).
  server.keepAliveTimeout = 65_000;
  server.headersTimeout = 70_000;

  server.on("upgrade", (request: IncomingMessage, socket: Duplex) => {
    const url = new URL(request.url ?? "/", "http://relay.invalid");

    const groupId = groupFromPath(url.pathname, "/registry/", "/ws");
    if (groupId !== null) {
      const deviceId = authenticate(request, url, true);
      if (deviceId === null) {
        socket.end("HTTP/1.1 401 Unauthorized\r\n\r\n");
        return;
      }
      if (!isMember(db, groupId, deviceId)) {
        socket.end("HTTP/1.1 403 Forbidden\r\n\r\n");
        return;
      }
      const ws = acceptWebSocket(request, socket, deviceId);
      if (ws === null) return;
      hub.attach(groupId, ws);
      ws.onMessage = (text) => hub.onMessage(groupId, ws, text);
      ws.onClose = () => hub.detach(groupId, ws);
      return;
    }

    const device = deviceFromPath(url.pathname);
    if (device !== null && device.rest === "ws") {
      const caller = authenticate(request, url, true);
      if (caller === null) {
        socket.end("HTTP/1.1 401 Unauthorized\r\n\r\n");
        return;
      }
      const target = device.deviceId;
      if (deviceRow(db, target) === undefined) {
        socket.end("HTTP/1.1 404 Not Found\r\n\r\n");
        return;
      }
      const role = url.searchParams.get("role") === "host" ? "host" : "client";
      if (role === "host") {
        // The device's own backend claims the room; every client dial is
        // checked against the group it shares with this device.
        if (caller !== target) {
          socket.end("HTTP/1.1 403 Forbidden\r\n\r\n");
          return;
        }
      } else if (!mayReach(db, caller, target)) {
        socket.end("HTTP/1.1 403 Forbidden\r\n\r\n");
        return;
      }
      const ws = acceptWebSocket(request, socket, caller);
      if (ws === null) return;
      touchDevice(db, caller, nowFn());
      const conn = devices.attach(target, ws, {
        role,
        connId: url.searchParams.get("connId") ?? randomUUID(),
        deviceId: caller,
        nudgeAck: url.searchParams.get("nudgeAck") === "1",
      });
      ws.onActivity = () => devices.markActivity(conn);
      ws.onMessage = () => devices.onText(conn);
      ws.onBinary = (bytes) => devices.onBinary(conn, bytes);
      ws.onClose = () => devices.detach(conn);
      return;
    }

    const chat = chatFromPath(url.pathname);
    if (chat !== null && chat.route === "/ws") {
      const caller = authenticate(request, url, true);
      if (caller === null) {
        socket.end("HTTP/1.1 401 Unauthorized\r\n\r\n");
        return;
      }
      if (authorizeChat(db, chat.chatId, caller, nowFn()) === undefined) {
        socket.end("HTTP/1.1 403 Forbidden\r\n\r\n");
        return;
      }
      const ws = acceptWebSocket(request, socket, caller);
      if (ws === null) return;
      touchDevice(db, caller, nowFn());
      const hostDevice = url.searchParams.get("hostDevice") ?? "";
      chats.attach(chat.chatId, ws, caller, hostDevice);
      ws.onMessage = () => chats.onText(chat.chatId, ws);
      ws.onBinary = (bytes) => chats.onBinary(chat.chatId, ws, bytes);
      ws.onClose = () => chats.detach(chat.chatId, ws);
      return;
    }

    socket.end("HTTP/1.1 404 Not Found\r\n\r\n");
  });

  return {
    server,
    db,
    listen(port = 0, host = "127.0.0.1"): Promise<string> {
      return new Promise((resolve, reject) => {
        server.once("error", reject);
        server.listen(port, host, () => {
          const address = server.address();
          if (address === null || typeof address === "string") {
            reject(new Error("relay did not get a TCP address"));
            return;
          }
          resolve(`http://${host}:${address.port}`);
        });
      });
    },
    close(): Promise<void> {
      return new Promise((resolve, reject) => {
        server.close((error) => (error ? reject(error) : resolve()));
      });
    },
  };
}

/** `node src/server.ts` — the self-hosted default. */
if (import.meta.url === `file://${process.argv[1]}`) {
  const port = Number(process.env.NIA_RELAY_PORT ?? 28641);
  const host = process.env.NIA_RELAY_HOST ?? "127.0.0.1";
  const database = process.env.NIA_RELAY_DB ?? "nia-relay.sqlite";
  const relay = createRelay({ database });
  relay.listen(port, host).then((url) => {
    console.log(`[relay] listening on ${url} (db: ${database})`);
  });
}
