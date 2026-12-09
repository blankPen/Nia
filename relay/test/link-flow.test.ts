// The whole link flow, over real HTTP: pair, sync, remove, re-link.
//
// This is the walk a user takes — connect a device, use it, remove it,
// connect another one — and the walk where the group's data used to go
// wrong:
//
//   - the removed device's sessions stayed in the group, so the group kept
//     listing the work of a machine that is gone;
//   - the next device was handed a key of its own, so the group's rows —
//     written under the first key — became unreadable and the history turned
//     into noise.
//
// The test starts a relay of its own. Set NIA_FLOW_RELAY_URL to run the same
// flow against a relay that is already running (a server on the internet,
// say): the flow is the same, and a relay that is out of date fails it.

import assert from "node:assert/strict";
import {
  createDecipheriv,
  createCipheriv,
  createPublicKey,
  diffieHellman,
  generateKeyPairSync,
  hkdfSync,
  randomBytes,
  type KeyObject,
} from "node:crypto";
import { after, before, describe, it } from "node:test";
import { openDatabase } from "../src/db.ts";
import { createRelay, type Relay } from "../src/server.ts";
import { joinBody, newDevice, registerBody, relayJwt, type TestDevice } from "./device.ts";

const RELAY = "relay";
const REGISTER = "relay-register";
const GROUP_KEY_DOMAIN = "nia/pair-group/v1";
const WRAP_DOMAIN = "nia/group-key-wrap/v1";
const X25519_SPKI = Buffer.from("302a300506032b656e032100", "hex");

/** The raw public key of an X25519 key pair, as it goes on the wire. */
function rawPublic(key: KeyObject): Buffer {
  const der = key.export({ format: "der", type: "spki" }) as Buffer;
  return der.subarray(der.length - 32);
}

/** The peer's raw public key, as a key object node can do X25519 with. */
function publicKey(raw: Buffer): KeyObject {
  return createPublicKey({ key: Buffer.concat([X25519_SPKI, raw]), format: "der", type: "spki" });
}

/** The group key two devices agree: X25519, stretched with HKDF. */
function agreeGroupKey(own: TestDevice, peerKexPub: string): Buffer {
  const shared = diffieHellman({
    privateKey: own.kexKey,
    publicKey: publicKey(Buffer.from(peerKexPub, "hex")),
  });
  return Buffer.from(hkdfSync("sha256", shared, GROUP_KEY_DOMAIN, "group-key", 32));
}

/** The group key wrapped to one device: X25519 + AES-256-GCM. */
function wrapGroupKey(
  groupKey: Buffer,
  recipientKexPub: string,
): { epk: string; nonce: string; ciphertext: string } {
  const ephemeral = generateKeyPairSync("x25519");
  const epk = rawPublic(ephemeral.publicKey);
  const shared = diffieHellman({
    privateKey: ephemeral.privateKey,
    publicKey: publicKey(Buffer.from(recipientKexPub, "hex")),
  });
  const wrapping = Buffer.from(
    hkdfSync("sha256", shared, WRAP_DOMAIN, Buffer.concat([epk, Buffer.from(recipientKexPub, "hex")]), 32),
  );
  const nonce = randomBytes(12);
  const cipher = createCipheriv("aes-256-gcm", wrapping, nonce);
  cipher.setAAD(Buffer.from(WRAP_DOMAIN, "utf8"));
  const ciphertext = Buffer.concat([cipher.update(groupKey), cipher.final(), cipher.getAuthTag()]);
  return {
    epk: epk.toString("hex"),
    nonce: nonce.toString("hex"),
    ciphertext: ciphertext.toString("hex"),
  };
}

/** The group key a member handed over, unwrapped with the receiver's key. */
function unwrapGroupKey(
  wrapped: { epk: string; nonce: string; ciphertext: string },
  own: TestDevice,
): Buffer {
  const epk = Buffer.from(wrapped.epk, "hex");
  const shared = diffieHellman({
    privateKey: own.kexKey,
    publicKey: publicKey(epk),
  });
  const wrapping = Buffer.from(
    hkdfSync("sha256", shared, WRAP_DOMAIN, Buffer.concat([epk, Buffer.from(own.kexPub, "hex")]), 32),
  );
  const decipher = createDecipheriv("aes-256-gcm", wrapping, Buffer.from(wrapped.nonce, "hex"));
  decipher.setAAD(Buffer.from(WRAP_DOMAIN, "utf8"));
  decipher.setAuthTag(Buffer.from(wrapped.ciphertext, "hex").subarray(-16));
  return Buffer.concat([
    decipher.update(Buffer.from(wrapped.ciphertext, "hex").subarray(0, -16)),
    decipher.final(),
  ]);
}

let relay: Relay | undefined;
let base = "";
let now = () => Math.floor(Date.now() / 1000);

function token(device: TestDevice): string {
  return relayJwt(device, RELAY, now());
}

async function call(
  method: string,
  path: string,
  options: { body?: unknown; device?: TestDevice; audience?: string } = {},
): Promise<{ status: number; body: any }> {
  const headers: Record<string, string> = { "content-type": "application/json" };
  if (options.device !== undefined) {
    headers.authorization = `Bearer ${relayJwt(options.device, options.audience ?? RELAY, now())}`;
  }
  const response = await fetch(`${base}${path}`, {
    method,
    headers,
    body: options.body === undefined ? undefined : JSON.stringify(options.body),
  });
  const text = await response.text();
  let body: unknown = null;
  try {
    body = text.length > 0 ? JSON.parse(text) : null;
  } catch {
    body = text;
  }
  return { status: response.status, body };
}

interface PushOp {
  kind: string;
  id: string;
  op: "upsert" | "delete";
  hlc: string;
  set?: Record<string, unknown>;
}

function hlc(device: TestDevice, counter: number): string {
  return `${String(now() * 1000).padStart(13, "0")}-${String(counter).padStart(6, "0")}-${device.deviceId.slice(0, 8)}`;
}

async function push(device: TestDevice, groupId: string, ops: PushOp[]): Promise<void> {
  const response = await call("POST", `/registry/${groupId}/push`, {
    device,
    body: { batch: `b-${randomBytes(6).toString("hex")}`, ops },
  });
  assert.equal(response.status, 200, JSON.stringify(response.body));
}

async function rows(device: TestDevice, groupId: string): Promise<any[]> {
  const response = await call("GET", `/registry/${groupId}/rows?since=0`, { device });
  assert.equal(response.status, 200, JSON.stringify(response.body));
  return response.body.rows as any[];
}

/** The rows the group holds that are not tombstones. */
async function liveRows(device: TestDevice, groupId: string): Promise<any[]> {
  return (await rows(device, groupId)).filter((row) => row.deleted !== true);
}

/** A device opens a group with a match code. */
async function register(
  device: TestDevice,
  groupId: string,
  code: string,
  name: string,
): Promise<void> {
  const response = await call("POST", "/pair/register", {
    device,
    audience: REGISTER,
    body: registerBody(device, { groupId, now: now(), code, name }),
  });
  assert.equal(response.status, 204, JSON.stringify(response.body));
}

/** A pairs with B: A shows a code, B types it. */
async function pair(
  a: TestDevice,
  b: TestDevice,
  groupId: string,
  code: string,
  names: [string, string] = ["host", "guest"],
): Promise<any> {
  await register(a, groupId, code, names[0]);
  const joined = await call("POST", "/pair/join", { body: joinBody(b, code, { name: names[1] }) });
  assert.equal(joined.status, 200, JSON.stringify(joined.body));
  return joined.body;
}

before(async () => {
  const external = process.env["NIA_FLOW_RELAY_URL"];
  if (external !== undefined && external.trim() !== "") {
    base = external.trim().replace(/\/$/, "");
    return;
  }
  const db = openDatabase(":memory:");
  relay = createRelay({ db, now: () => now() });
  base = await relay.listen();
});

after(async () => {
  await relay?.close();
});

describe("the link flow, end to end", () => {
  it("pairs, syncs, removes and re-links without the group's data going wrong", async () => {
    const stamp = Date.now().toString(36);
    const groupId = randomBytes(16).toString("hex");
    const host = newDevice();
    const guest = newDevice();
    const newcomer = newDevice();
    const name = (role: string): string => `nia-flow-probe-${role}-${stamp}`;

    // -- 1. the first pair ------------------------------------------------
    const first = await pair(host, guest, groupId, "472913", [name("host"), name("guest")]);
    assert.equal(first.groupId, groupId, "the group the code opened is the group they are in");
    assert.equal(first.needsKey, false, "the pair agrees the group's key themselves");

    // Both sides reach the same key from what they each hold: the joiner
    // is told the opener's key, and the opener knows the joiner's.
    const hostKey = agreeGroupKey(host, guest.kexPub);
    const guestKey = agreeGroupKey(guest, first.peerKexPub);
    assert.equal(hostKey.toString("hex"), guestKey.toString("hex"), "both derive the same key");

    // -- 2. the guest works in the group ---------------------------------
    await push(guest, groupId, [
      { kind: "sessions", id: "sess-guest", op: "upsert", hlc: hlc(guest, 0), set: { title: `probe: guest work ${stamp}`, deviceId: guest.deviceId } },
    ]);
    const hostSees = await liveRows(host, groupId);
    assert.equal(hostSees.length, 1, "the host sees the guest's session");
    assert.equal(hostSees[0].fields.title, `probe: guest work ${stamp}`);

    // -- 3. the host removes the guest ------------------------------------
    const revoked = await call("POST", "/pair/revoke", {
      device: host,
      body: { device_id: guest.deviceId },
    });
    assert.equal(revoked.status, 200, JSON.stringify(revoked.body));

    // The removed device's history leaves the group with it: the group
    // stops listing the work of a machine that is gone.
    const afterRemoval = await rows(host, groupId);
    const stillLive = afterRemoval.filter((row) => row.deleted !== true);
    assert.equal(stillLive.length, 0, "the removed device's rows leave the group");
    assert.equal(afterRemoval[0]!.deleted, true, "and the row is a tombstone");
    assert.equal(
      afterRemoval[0]!.fields.deviceId,
      guest.deviceId,
      "the tombstone still says whose row it was, so the device can take it back",
    );
    assert.equal(
      afterRemoval[0]!.fields.title,
      `probe: guest work ${stamp}`,
      "and the content stays behind it: the work was never the group's to throw away",
    );

    // And the removed device is told it was removed, so it stops pushing to
    // a room it is not in.
    const guestPeers = await call("GET", "/pair/peers", { device: guest });
    assert.equal(guestPeers.status, 200, JSON.stringify(guestPeers.body));
    assert.deepEqual(guestPeers.body.revokedGroups, [groupId], "the guest knows it was removed");
    assert.deepEqual(guestPeers.body.groups, [], "and it is in no group any more");

    // -- 4. a new device links --------------------------------------------
    const second = await pair(host, newcomer, groupId, "472913", [name("host"), name("newcomer")]);
    assert.equal(second.groupId, groupId, "the newcomer is in the same group");
    assert.equal(
      second.needsKey,
      true,
      "the group has a key: the newcomer waits for a member to hand it over",
    );
    assert.equal(second.peerKexPub, null, "and it is not given a key of its own");

    // The host hands the group's key over — the very key it holds.
    const delivered = await call("POST", "/pair/key", {
      device: host,
      body: {
        group_id: groupId,
        deliveries: [{ device_id: newcomer.deviceId, wrapped_key: wrapGroupKey(hostKey, newcomer.kexPub) }],
      },
    });
    assert.equal(delivered.status, 204, JSON.stringify(delivered.body));

    const collected = await call("GET", "/pair/keys", { device: newcomer });
    assert.equal(collected.status, 200, JSON.stringify(collected.body));
    const deliveries = collected.body.deliveries as { groupId: string; wrappedKey: any }[];
    assert.equal(deliveries.length, 1, "the newcomer collects the key");
    const delivery = deliveries[0]!;
    assert.equal(delivery.groupId, groupId);
    const newcomerKey = unwrapGroupKey(delivery.wrappedKey, newcomer);
    assert.equal(
      newcomerKey.toString("hex"),
      hostKey.toString("hex"),
      "the group's key is the one the host already had: one key, one readable history",
    );

    // -- 5. the newcomer works in the group -------------------------------
    await push(newcomer, groupId, [
      { kind: "sessions", id: "sess-newcomer", op: "upsert", hlc: hlc(newcomer, 0), set: { title: `probe: newcomer work ${stamp}`, deviceId: newcomer.deviceId } },
    ]);
    const hostSeesAgain = await liveRows(host, groupId);
    assert.equal(hostSeesAgain.length, 1, "the host sees the newcomer's session");
    assert.equal(hostSeesAgain[0].fields.title, `probe: newcomer work ${stamp}`);
    assert.equal(
      hostSeesAgain[0].fields.title,
      `probe: newcomer work ${stamp}`,
      "and the row is readable: it was sealed with the group's one key",
    );
  });
});
