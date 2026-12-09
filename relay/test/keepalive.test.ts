// The transport keepalive, on every room.
//
// The client half keeps its sockets alive with a text `"ping"` every few
// seconds (crates/sync/src/socket.rs `PING_INTERVAL`,
// crates/rpc/src/device_room.rs `PING_INTERVAL`). It is NOT a protocol
// frame: the registry room reads a text frame as JSON and closes the socket
// on garbage, the chat room closes it on any text at all. So the transport
// answers the keepalive itself — a text `"pong"`, which every client half
// drops — and no room ever sees it.
//
// Without this the relay killed every socket every fifteen seconds: the
// registry session (and with it the chat session and the device link) was
// down half the time, the client redialed in a hot loop, and the UI showed
// "reconnecting" most of the time.

import assert from "node:assert/strict";
import { randomBytes } from "node:crypto";
import { after, before, describe, it } from "node:test";
import { openDatabase } from "../src/db.ts";
import { handlePairRequest, resetClaimLimiter, type PairContext } from "../src/pair-routes.ts";
import { createRelay, type Relay } from "../src/server.ts";
import { joinBody, newDevice, registerBody, relayJwt, type TestDevice } from "./device.ts";

const RELAY = "relay";
const REGISTER = "relay-register";
const GROUP = "ab".repeat(16);
const NOW = 1_700_000_000;
const CODE = "472913";

interface Ctx {
  relay: Relay;
  base: string;
  now: { value: number };
  a: TestDevice;
  b: TestDevice;
}

let current: Ctx;

before(async () => {
  const db = openDatabase(":memory:");
  resetClaimLimiter(db);
  const now = { value: NOW };
  const ctx: PairContext = { db, now: () => now.value, pepper: randomBytes(32) };
  const a = newDevice();
  const b = newDevice();
  // A opens the group with a match code; B types it and joins.
  const registered = handlePairRequest(ctx, {
    method: "POST",
    path: "/pair/register",
    headers: { authorization: `Bearer ${relayJwt(a, REGISTER, now.value)}` },
    body: registerBody(a, { groupId: GROUP, now: now.value, code: CODE }),
  });
  assert.equal(registered.status, 204, JSON.stringify(registered.body));
  const joined = handlePairRequest(ctx, {
    method: "POST",
    path: "/pair/join",
    headers: {},
    body: joinBody(b, CODE),
  });
  assert.equal(joined.status, 200, JSON.stringify(joined.body));

  const relay = createRelay({ db, now: () => now.value });
  const base = await relay.listen();
  current = { relay, base, now, a, b };
});

after(async () => {
  await current?.relay.close();
});

function token(device: TestDevice): string {
  return relayJwt(device, RELAY, current.now.value);
}

/** A socket that records the text frames it is sent. */
interface Socket {
  socket: WebSocket;
  texts: string[];
  closed: () => boolean;
  send(text: string): void;
  waitForText(predicate: (text: string) => boolean, timeoutMs?: number): Promise<string>;
  close(): void;
}

function open(url: string): Promise<Socket> {
  return new Promise((resolve, reject) => {
    const socket = new WebSocket(url);
    const texts: string[] = [];
    const waiters: {
      predicate: (text: string) => boolean;
      resolve: (text: string) => void;
      timer: ReturnType<typeof setTimeout>;
    }[] = [];
    let wasClosed = false;
    socket.addEventListener("message", (event: MessageEvent) => {
      const text = String(event.data);
      texts.push(text);
      for (let i = 0; i < waiters.length; i += 1) {
        if (!waiters[i]!.predicate(text)) continue;
        const waiter = waiters.splice(i, 1)[0]!;
        clearTimeout(waiter.timer);
        waiter.resolve(text);
        i -= 1;
      }
    });
    socket.addEventListener("close", () => {
      wasClosed = true;
    });
    socket.addEventListener("error", () => {
      if (socket.readyState !== WebSocket.OPEN) reject(new Error("websocket did not open"));
    });
    socket.addEventListener("open", () => {
      resolve({
        socket,
        texts,
        closed: () => wasClosed || socket.readyState === WebSocket.CLOSED,
        send: (text: string) => socket.send(text),
        waitForText: (predicate, timeoutMs = 3_000) =>
          new Promise<string>((res, rej) => {
            const existing = texts.find(predicate);
            if (existing !== undefined) {
              res(existing);
              return;
            }
            const timer = setTimeout(
              () => rej(new Error("timed out waiting for a text frame")),
              timeoutMs,
            );
            waiters.push({ predicate, resolve: res, timer });
          }),
        close: () => socket.close(),
      });
    });
  });
}

describe("the transport keepalive", () => {
  it("keeps an idle HTTP connection open longer than the clients drop it", () => {
    // The Rust client pools its HTTP connections for 30s
    // (crates/client/src/auth.rs). Node's 5s default closed them first, so
    // the next request died on the wire and pairing reported a healthy relay
    // as unreachable.
    assert.ok(current.relay.server.keepAliveTimeout >= 60_000);
    assert.ok(
      current.relay.server.headersTimeout > current.relay.server.keepAliveTimeout,
      "Node requires headersTimeout above keepAliveTimeout",
    );
  });

  it("answers a ping on the registry room and keeps the socket", async () => {
    const base = current.base.replace(/^http/, "ws");
    const client = await open(
      `${base}/registry/${GROUP}/ws?token=${encodeURIComponent(token(current.a))}`,
    );
    client.send("ping");
    assert.equal(await client.waitForText((text) => text === "pong"), "pong");
    // The socket is still good: the room still answers its protocol.
    client.send(JSON.stringify({ t: "hello", cursor: null, device: current.a.deviceId }));
    const state = await client.waitForText((text) => text.includes('"state"'));
    assert.match(state, /"t":"state"/);
    assert.equal(client.closed(), false);
    client.close();
  });

  it("answers a ping on the chat room and keeps the socket", async () => {
    const base = current.base.replace(/^http/, "ws");
    const client = await open(
      `${base}/chat2/chat-1/ws?token=${encodeURIComponent(token(current.a))}&device=${encodeURIComponent(current.a.deviceId)}`,
    );
    client.send("ping");
    assert.equal(await client.waitForText((text) => text === "pong"), "pong");
    assert.equal(client.closed(), false);
    client.close();
  });

  it("answers a ping on the device room and keeps the socket", async () => {
    const base = current.base.replace(/^http/, "ws");
    // (The host claims its own room: the caller is the target.)
    const client = await open(
      `${base}/device/${current.b.deviceId}/ws?role=host&token=${encodeURIComponent(token(current.b))}`,
    );
    client.send("ping");
    assert.equal(await client.waitForText((text) => text === "pong"), "pong");
    assert.equal(client.closed(), false);
    client.close();
  });

  it("still closes a socket that speaks nonsense", async () => {
    const base = current.base.replace(/^http/, "ws");
    const client = await open(
      `${base}/registry/${GROUP}/ws?token=${encodeURIComponent(token(current.a))}`,
    );
    client.send("not json at all");
    await client.waitForText(() => false, 200).catch(() => undefined);
    await new Promise((resolve) => setTimeout(resolve, 200));
    assert.equal(client.closed(), true);
  });
});

describe("the registry rows over HTTPS", () => {
  it("answers since=0 with the whole state", async () => {
    const response = await fetch(`${current.base}/registry/${GROUP}/rows?since=0`, {
      headers: { authorization: `Bearer ${token(current.a)}` },
    });
    assert.equal(response.status, 200);
    const body = (await response.json()) as { seq: number; full: boolean; rows: unknown[] };
    // `since=0` is a replica with nothing applied asking for the whole table
    // (its digest-repair path zeroes the cursor). Answering it as a delta
    // made that repair a no-op: the client could never learn which local
    // rows the room lacks and never re-seeded them. The client's pull body
    // needs this field: without it the pull cannot be read at all.
    assert.equal(typeof body.full, "boolean");
    assert.equal(body.full, true);
    assert.equal(typeof body.seq, "number");
    assert.ok(Array.isArray(body.rows));
  });

  it("answers a cursor the room has reached with a delta", async () => {
    const hlc = `${String(NOW * 1000).padStart(13, "0")}-000000-${current.a.deviceId.slice(0, 8)}`;
    const pushed = await fetch(`${current.base}/registry/${GROUP}/push`, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        authorization: `Bearer ${token(current.a)}`,
      },
      body: JSON.stringify({
        batch: "b-delta",
        ops: [{ kind: "chats", id: "delta-chat", op: "upsert", hlc, set: { title: "x" } }],
      }),
    });
    assert.equal(pushed.status, 200);
    const response = await fetch(`${current.base}/registry/${GROUP}/rows?since=1`, {
      headers: { authorization: `Bearer ${token(current.a)}` },
    });
    const body = (await response.json()) as { full: boolean };
    assert.equal(body.full, false);
  });

  it("says the state is whole when the cursor is ahead of the room", async () => {
    const response = await fetch(`${current.base}/registry/${GROUP}/rows?since=9999`, {
      headers: { authorization: `Bearer ${token(current.a)}` },
    });
    const body = (await response.json()) as { full: boolean };
    assert.equal(body.full, true);
  });
});
