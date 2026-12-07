// Fragmented messages (RFC 6455 §5.4), end to end through a device room.
//
// Nia's Rust clients split every WebSocket message over 16 KiB into 4 KiB
// pieces, with a ping slipped between them (crates/sync/src/socket.rs
// `send_message`: the pings let the far side answer while a slow uplink is
// still draining the message). Every attachment chunk is 680 KiB and every
// chat2 row over 16 KiB travels that way, so a relay that reads the opening
// fragment as a message of its own tears the payload, treats the continuation
// frames as an unknown opcode, and closes the socket — which is exactly how
// sent images stopped reaching the other devices.

import assert from "node:assert/strict";
import { createHash, randomBytes } from "node:crypto";
import { connect } from "node:net";
import { describe, it } from "node:test";
import { addMember, ensureGroup, openDatabase, upsertDevice } from "../src/db.ts";
import { decodeDeviceFrame, encodeDeviceFrame, type DeviceFrameHeader } from "../src/device-room.ts";
import { createRelay, type Relay } from "../src/server.ts";
import { newDevice, relayJwt, type TestDevice } from "./device.ts";

const RELAY = "relay";
const GROUP = "ab".repeat(16);
const NOW = 1_700_000_000;
const OP_CONT = 0x0;
const OP_BINARY = 0x2;
const OP_PING = 0x9;
/** Nia's `FRAGMENT_BYTES`. */
const PIECE = 4096;

interface Ctx {
  relay: Relay;
  base: string;
  now: { value: number };
  a: TestDevice; // the room's own device (host)
  b: TestDevice; // a paired device (client)
}

async function context(): Promise<Ctx> {
  const db = openDatabase(":memory:");
  const now = { value: NOW };
  const a = newDevice();
  const b = newDevice();
  for (const device of [a, b]) {
    upsertDevice(
      db,
      { id: device.deviceId, signPub: device.signPub, kexPub: device.kexPub },
      now.value,
    );
  }
  ensureGroup(db, GROUP, now.value);
  addMember(db, GROUP, a.deviceId, now.value);
  addMember(db, GROUP, b.deviceId, now.value);
  const relay = createRelay({ db, now: () => now.value });
  const base = await relay.listen();
  return { relay, base, now, a, b };
}

function roomUrl(ctx: Ctx, caller: TestDevice, target: TestDevice, role: string, connId?: string): string {
  const base = ctx.base.replace(/^http/, "ws");
  const token = relayJwt(caller, RELAY, ctx.now.value);
  const conn = connId === undefined ? "" : `&connId=${encodeURIComponent(connId)}`;
  return `${base}/device/${target.deviceId}/ws?role=${role}${conn}&token=${encodeURIComponent(token)}`;
}

interface Frame {
  header: DeviceFrameHeader;
  payload: string;
}

/** The host end: Node's WebSocket client, which always sends whole messages. */
function openHost(url: string): Promise<{ next(predicate?: (f: Frame) => boolean, ms?: number): Promise<Frame>; close(): void }> {
  return new Promise((resolve, reject) => {
    const socket = new WebSocket(url);
    socket.binaryType = "arraybuffer";
    const queue: Frame[] = [];
    const waiters: { predicate: (frame: Frame) => boolean; resolve: (f: Frame) => void; timer: ReturnType<typeof setTimeout> }[] = [];
    const flush = () => {
      for (let i = 0; i < queue.length; i += 1) {
        const frame = queue[i]!;
        const index = waiters.findIndex((w) => w.predicate(frame));
        if (index < 0) continue;
        const waiter = waiters.splice(index, 1)[0]!;
        clearTimeout(waiter.timer);
        queue.splice(i, 1);
        i -= 1;
        waiter.resolve(frame);
      }
    };
    socket.addEventListener("message", (event: MessageEvent) => {
      const { header, payload } = decodeDeviceFrame(Buffer.from(event.data as ArrayBuffer));
      queue.push({ header, payload: payload.toString("utf8") });
      flush();
    });
    socket.addEventListener("open", () => {
      resolve({
        next(predicate = () => true, ms = 3_000) {
          const ready = queue.find(predicate);
          if (ready !== undefined) {
            queue.splice(queue.indexOf(ready), 1);
            return Promise.resolve(ready);
          }
          return new Promise<Frame>((res, rej) => {
            const timer = setTimeout(() => {
              const index = waiters.findIndex((w) => w.timer === timer);
              if (index >= 0) waiters.splice(index, 1);
              rej(new Error("timed out waiting for a frame"));
            }, ms);
            waiters.push({ predicate, resolve: res, timer });
          });
        },
        close() {
          socket.close();
        },
      });
    });
    socket.addEventListener("error", () => reject(new Error("socket failed to open")));
  });
}

/** A client that fragments by hand, as the Rust pump does. */
interface RawClient {
  frame(payload: Buffer, fin: boolean, opcode: number): void;
  /** Settles when the relay (or the test) closed the socket. */
  closed: Promise<void>;
  close(): void;
}

function maskFrame(opcode: number, payload: Buffer, fin: boolean): Buffer {
  const mask = randomBytes(4);
  let header: Buffer;
  if (payload.length < 126) {
    header = Buffer.alloc(2);
    header[1] = 0x80 | payload.length;
  } else if (payload.length < 65536) {
    header = Buffer.alloc(4);
    header[1] = 0x80 | 126;
    header.writeUInt16BE(payload.length, 2);
  } else {
    header = Buffer.alloc(10);
    header[1] = 0x80 | 127;
    header.writeBigUInt64BE(BigInt(payload.length), 2);
  }
  header[0] = (fin ? 0x80 : 0x00) | opcode;
  const body = Buffer.from(payload);
  for (let i = 0; i < body.length; i += 1) body[i] = body[i]! ^ mask[i % 4]!;
  return Buffer.concat([header, mask, body]);
}

function rawDial(url: string): Promise<RawClient> {
  const target = new URL(url);
  return new Promise((resolve, reject) => {
    const socket = connect(Number(target.port), target.hostname, () => {
      socket.write(
        `GET ${target.pathname}${target.search} HTTP/1.1\r\n` +
          `Host: ${target.host}\r\n` +
          "Upgrade: websocket\r\n" +
          "Connection: Upgrade\r\n" +
          `Sec-WebSocket-Key: ${randomBytes(16).toString("base64")}\r\n` +
          "Sec-WebSocket-Version: 13\r\n\r\n",
      );
    });
    let seen = Buffer.alloc(0);
    const onData = (chunk: Buffer) => {
      seen = Buffer.concat([seen, chunk]);
      const end = seen.indexOf("\r\n\r\n");
      if (end < 0) return;
      const head = seen.subarray(0, end).toString("latin1");
      if (!head.startsWith("HTTP/1.1 101")) {
        socket.destroy();
        reject(new Error(head.split("\r\n")[0] ?? "upgrade refused"));
        return;
      }
      // (The relay's own replies — pongs — are never read here.)
      socket.off("data", onData);
      socket.on("error", () => {});
      let didClose: () => void = () => {};
      const closed = new Promise<void>((done) => {
        didClose = done;
      });
      socket.on("close", () => didClose());
      resolve({
        frame(payload, fin, opcode) {
          socket.write(maskFrame(opcode, payload, fin));
        },
        closed,
        close() {
          socket.destroy();
        },
      });
    };
    socket.on("data", onData);
    socket.on("error", reject);
  });
}

describe("fragmented frames", () => {
  it("reassembles a client's 4 KiB pieces into the one device frame the room gets", async () => {
    const ctx = await context();
    const host = await openHost(roomUrl(ctx, ctx.a, ctx.a, "host"));
    const client = await rawDial(roomUrl(ctx, ctx.b, ctx.a, "client", "conn-frag"));

    // The desktop's `UploadChunk` payload, byte for byte: 680 000 base64
    // chars — the chunk every sent image travels in.
    const body = "x".repeat(680_000);
    const frame = encodeDeviceFrame(
      { s: "rpc", k: "rpc" } as DeviceFrameHeader,
      Buffer.from(body, "utf8"),
    );
    const pieces: Buffer[] = [];
    for (let at = 0; at < frame.length; at += PIECE) pieces.push(frame.subarray(at, at + PIECE));
    assert.ok(pieces.length > 4, "the frame must actually be fragmented");
    for (let i = 0; i < pieces.length; i += 1) {
      client.frame(pieces[i]!, i === pieces.length - 1, i === 0 ? OP_BINARY : OP_CONT);
      // The pump's ping between pieces: the far side answers even mid-message.
      if (i + 1 < pieces.length) client.frame(Buffer.alloc(0), true, OP_PING);
    }
    const got = await host.next((f) => f.header.k === "rpc", 4_000);
    assert.equal(got.header.fromDevice, ctx.b.deviceId);
    assert.equal(got.payload.length, body.length);
    assert.equal(got.payload, body);

    // The buffer is not left mid-message: the next frame stands on its own.
    client.frame(encodeDeviceFrame({ s: "rpc", k: "rpc" } as DeviceFrameHeader, Buffer.from("after")), true, OP_BINARY);
    const after = await host.next((f) => f.header.k === "rpc" && f.payload === "after", 4_000);
    assert.equal(after.payload, "after");

    client.close();
    host.close();
    await ctx.relay.close();
  });

  it("closes a message that reassembles past the frame cap", async () => {
    const ctx = await context();
    const host = await openHost(roomUrl(ctx, ctx.a, ctx.a, "host"));
    const client = await rawDial(roomUrl(ctx, ctx.b, ctx.a, "client", "conn-huge"));
    // 1 MiB is the cap; keep sending pieces until well past it.
    const piece = Buffer.alloc(PIECE, 0x41);
    for (let i = 0; i < 300; i += 1) {
      client.frame(piece, false, i === 0 ? OP_BINARY : OP_CONT);
    }
    // The relay closes (1009) instead of buffering a runaway message, and
    // the host never sees half a frame.
    await Promise.race([
      client.closed,
      new Promise((_, reject) => setTimeout(() => reject(new Error("relay did not close")), 4_000)),
    ]);
    await assert.rejects(host.next(() => false, 300), /timed out/);
    client.close();
    host.close();
    await ctx.relay.close();
  });
});
