// The relay's pairing protocol: device auth, match codes, and the /pair/* API.

import assert from "node:assert/strict";
import { after, before, describe, it } from "node:test";
import { groupKeyPeer, groupKeySeed, openDatabase } from "../src/db.ts";
import {
  handlePairRequest,
  resetClaimLimiter,
  type PairContext,
  type Request,
  type Response,
} from "../src/pair-routes.ts";
import { createRelay } from "../src/server.ts";
import {
  joinBody,
  matchSalt,
  newDevice,
  registerBody,
  relayJwt,
  type TestDevice,
} from "./device.ts";

const RELAY = "relay";
const REGISTER = "relay-register";
const G1 = "11".repeat(16);
const G2 = "22".repeat(16);
const G3 = "33".repeat(16);
const CODE = "472913";

interface Fixture {
  ctx: PairContext;
  now: { value: number };
  call(method: string, path: string, options?: { body?: unknown; token?: string; remote?: string }): Response;
  token(device: TestDevice): string;
}

function fixture(overrides: Partial<PairContext> = {}): Fixture {
  const db = openDatabase(":memory:");
  resetClaimLimiter(db);
  const now = { value: 1_700_000_000 };
  const ctx: PairContext = { db, now: () => now.value, ...overrides };
  const token = (device: TestDevice) => relayJwt(device, RELAY, now.value);
  return {
    ctx,
    now,
    token,
    call(method, path, options = {}) {
      const headers: Record<string, string | undefined> = {};
      if (options.token !== undefined) headers.authorization = `Bearer ${options.token}`;
      const request: Request = {
        method,
        path,
        headers,
        body: options.body,
        remote: options.remote,
      };
      return handlePairRequest(ctx, request);
    },
  };
}

/** A device opens a group with a match code. */
function register(f: Fixture, device: TestDevice, groupId: string, code = CODE): void {
  const body = registerBody(device, { groupId, now: f.now.value, code });
  const response = f.call("POST", "/pair/register", {
    token: relayJwt(device, REGISTER, f.now.value),
    body,
  });
  assert.equal(response.status, 204, JSON.stringify(response.body));
}

/** A pairs with B: A shows a code, B types it. Returns the group id. */
function pair(f: Fixture, a: TestDevice, b: TestDevice, groupId: string): string {
  register(f, a, groupId);
  const joined = f.call("POST", "/pair/join", { body: joinBody(b, CODE) });
  assert.equal(joined.status, 200, JSON.stringify(joined.body));
  return (joined.body as { groupId: string }).groupId;
}

describe("relay health", () => {
  it("answers over HTTP", async () => {
    const relay = createRelay({ now: () => 1_700_000_000 });
    const base = await relay.listen();
    try {
      const response = await fetch(`${base}/health`);
      assert.equal(response.status, 200);
      const body = (await response.json()) as { ok: boolean };
      assert.equal(body.ok, true);
    } finally {
      await relay.close();
    }
  });

  it("reports aggregate metrics without content", async () => {
    const relay = createRelay({ now: () => 1_700_000_000 });
    const base = await relay.listen();
    try {
      const response = await fetch(`${base}/metrics`);
      assert.equal(response.status, 200);
      const body = (await response.json()) as Record<string, unknown>;
      assert.equal(body.ok, true);
      for (const key of [
        "devices",
        "groups",
        "registryRows",
        "chatRows",
        "chatRowBytes",
        "checkpoints",
      ]) {
        assert.equal(typeof body[key], "number", key);
      }
      assert.equal("chatId" in body, false);
    } finally {
      await relay.close();
    }
  });
});

describe("device auth", () => {
  it("rejects requests without a token", () => {
    const f = fixture();
    assert.equal(f.call("GET", "/pair/peers").status, 401);
  });

  it("rejects a token from an unregistered device", () => {
    const f = fixture();
    const stranger = newDevice();
    assert.equal(f.call("GET", "/pair/peers", { token: f.token(stranger) }).status, 401);
  });

  it("rejects a token signed for another audience or past its expiry", () => {
    const f = fixture();
    const a = newDevice();
    const b = newDevice();
    pair(f, a, b, G1);
    const wrongAudience = relayJwt(a, "somewhere-else", f.now.value);
    assert.equal(f.call("GET", "/pair/peers", { token: wrongAudience }).status, 401);
    const expired = relayJwt(a, RELAY, f.now.value - 10_000);
    assert.equal(f.call("GET", "/pair/peers", { token: expired }).status, 401);
  });

  it("rejects a token whose signature does not cover its claims", () => {
    const f = fixture();
    const a = newDevice();
    const b = newDevice();
    pair(f, a, b, G1);
    const token = f.token(a);
    const [header, , signature] = token.split(".");
    const forged = Buffer.from(
      JSON.stringify({ sub: b.deviceId, aud: RELAY, exp: f.now.value + 200 }),
    ).toString("base64url");
    assert.equal(
      f.call("GET", "/pair/peers", { token: `${header}.${forged}.${signature}` }).status,
      401,
    );
  });
});

describe("pairing a second device", () => {
  it("walks register → join → peers, with nobody to approve", () => {
    const f = fixture();
    const a = newDevice();
    const b = newDevice();

    register(f, a, G1);
    const joined = f.call("POST", "/pair/join", { body: joinBody(b, CODE) });
    assert.equal(joined.status, 200, JSON.stringify(joined.body));
    const receipt = joined.body as {
      groupId: string;
      peerKexPub: string;
      peerDeviceId: string;
      needsKey: boolean;
    };
    assert.equal(receipt.groupId, G1);
    assert.equal(receipt.peerDeviceId, a.deviceId);
    assert.equal(receipt.peerKexPub, a.kexPub, "the joiner agrees the key with this device");
    assert.equal(receipt.needsKey, false);

    const peers = f.call("GET", "/pair/peers", { token: f.token(b) }).body as {
      peers: { deviceId: string; kexPub: string }[];
      keySeed: string | null;
      keyPeer: string | null;
    };
    assert.deepEqual(peers.peers.map((p) => p.deviceId), [a.deviceId]);
    assert.equal(peers.keySeed, a.deviceId, "the group key hangs off the device that opened it");
    assert.equal(peers.keyPeer, b.deviceId, "and off the device that joined it");
    // The peer publishes its key-agreement key: that is how the two devices
    // agree the group key without the relay ever holding it.
    assert.equal(
      peers.peers.find((p) => p.deviceId === a.deviceId)?.kexPub,
      a.kexPub,
    );
  });

  it("keeps the name each device goes by", () => {
    const f = fixture();
    const a = newDevice();
    const b = newDevice();
    pair(f, a, b, G1);

    const peers = f.call("GET", "/pair/peers", { token: f.token(b) }).body as {
      peers: { deviceId: string; name: string | null }[];
    };
    const seen = peers.peers.find((p) => p.deviceId === a.deviceId);
    assert.equal(seen?.name, `device-${a.deviceId.slice(0, 4)}`);
  });

  it("renames a device the group sees", () => {
    const f = fixture();
    const a = newDevice();
    const b = newDevice();
    pair(f, a, b, G1);

    assert.equal(
      f.call("POST", "/pair/name", { token: f.token(b), body: { name: "Ada's Mac" } }).status,
      200,
    );
    const peers = f.call("GET", "/pair/peers", { token: f.token(a) }).body as {
      peers: { deviceId: string; name: string | null }[];
    };
    const seen = peers.peers.find((p) => p.deviceId === b.deviceId);
    assert.equal(seen?.name, "Ada's Mac");
  });

  it("refuses a device pairing with itself", () => {
    const f = fixture();
    const a = newDevice();
    register(f, a, G1);
    assert.equal(f.call("POST", "/pair/join", { body: joinBody(a, CODE) }).status, 409);
  });

  it("refuses a join whose device_id does not match its key", () => {
    const f = fixture();
    const a = newDevice();
    const b = newDevice();
    register(f, a, G1);
    const body = { ...joinBody(b, CODE), device_id: "f".repeat(32) };
    assert.equal(f.call("POST", "/pair/join", { body }).status, 400);
  });

  it("spends a code once", () => {
    const f = fixture();
    const a = newDevice();
    const b = newDevice();
    const c = newDevice();
    register(f, a, G1);
    assert.equal(f.call("POST", "/pair/join", { body: joinBody(b, CODE) }).status, 200);
    assert.equal(
      f.call("POST", "/pair/join", { body: joinBody(c, CODE) }).status,
      409,
      "the code is spent",
    );
  });

  it("answers a lost join answer to the same device again", () => {
    const f = fixture();
    const a = newDevice();
    const b = newDevice();
    register(f, a, G1);
    const first = f.call("POST", "/pair/join", { body: joinBody(b, CODE) });
    assert.equal(first.status, 200);
    // The same device asking again: its first answer never arrived (a
    // connection the relay had closed, a timeout). It gets the same receipt
    // — not 409, which the page would read as "that code is wrong".
    const again = f.call("POST", "/pair/join", { body: joinBody(b, CODE) });
    assert.equal(again.status, 200);
    assert.deepEqual(again.body, first.body);
  });

  it("tells a later joiner that the key has to be handed over", () => {
    const f = fixture();
    const a = newDevice();
    const b = newDevice();
    const c = newDevice();
    pair(f, a, b, G1);

    // A shows a second code; the group already has a key, so C cannot
    // derive one and a member has to wrap it to C.
    register(f, a, G1, "112233");
    const joined = f.call("POST", "/pair/join", { body: joinBody(c, "112233") });
    assert.equal(joined.status, 200);
    const receipt = joined.body as { needsKey: boolean; peerKexPub: string | null };
    assert.equal(receipt.needsKey, true);
    assert.equal(receipt.peerKexPub, null);

    // A lost answer replays the same receipt, needsKey included.
    const again = f.call("POST", "/pair/join", { body: joinBody(c, "112233") });
    assert.equal(again.status, 200);
    assert.deepEqual(again.body, joined.body);
  });
});

describe("match code verification", () => {
  it("refuses a code that is not one of ours", () => {
    const f = fixture();
    const a = newDevice();
    const b = newDevice();
    register(f, a, G1);
    assert.equal(f.call("POST", "/pair/join", { body: joinBody(b, "999999") }).status, 404);
  });

  it("refuses a code that is not six digits", () => {
    const f = fixture();
    const b = newDevice();
    assert.equal(f.call("POST", "/pair/join", { body: joinBody(b, "12345") }).status, 400);
    assert.equal(f.call("POST", "/pair/join", { body: joinBody(b, "abcdef") }).status, 400);
  });

  it("refuses an expired code", () => {
    const f = fixture();
    const a = newDevice();
    const b = newDevice();
    register(f, a, G1);
    f.now.value += 601;
    assert.equal(f.call("POST", "/pair/join", { body: joinBody(b, CODE) }).status, 404);
  });

  it("reads a code that was written with spaces or dashes", () => {
    const f = fixture();
    const a = newDevice();
    const b = newDevice();
    register(f, a, G1);
    const joined = f.call("POST", "/pair/join", { body: joinBody(b, "472 913") });
    assert.equal(joined.status, 200, JSON.stringify(joined.body));
  });

  it("never stores the code itself", () => {
    const f = fixture();
    const a = newDevice();
    register(f, a, G1);
    const rows = f.ctx.db.prepare("SELECT * FROM pair_code").all() as {
      verifier: string;
      salt: string;
      code: string | undefined;
    }[];
    assert.equal(rows.length, 1);
    assert.equal(rows[0].code, undefined, "no column holds the code");
    assert.notEqual(rows[0].verifier, CODE);
    // The verifier is the stretched code: the same one the client computes.
    assert.equal(rows[0].verifier.length, 64);
    assert.equal(rows[0].salt, matchSalt().toString("hex"));
  });

  it("refuses a register whose token does not match the key it presents", () => {
    const f = fixture();
    const a = newDevice();
    const impostor = newDevice();
    const body = registerBody(a, { groupId: G1, now: f.now.value });
    const response = f.call("POST", "/pair/register", {
      token: relayJwt(impostor, REGISTER, f.now.value),
      body,
    });
    assert.equal(response.status, 401);
  });
});

describe("auto-grouping (star membership)", () => {
  it("pairing across two groups merges them into the smaller id", () => {
    const f = fixture();
    const a = newDevice();
    const b = newDevice();
    const c = newDevice();
    const d = newDevice();

    assert.equal(pair(f, a, b, G2), G2); // 2222…
    assert.equal(pair(f, c, d, G3), G3); // 3333…

    // B and C meet: B's group is 2222…, C's is 3333… — the union keeps 2222….
    register(f, c, G3);
    const joined = f.call("POST", "/pair/join", { body: joinBody(b, CODE) });
    assert.equal(joined.status, 200);
    assert.equal((joined.body as { groupId: string }).groupId, G2, "the smaller id survives");

    for (const device of [a, b, c, d]) {
      const peers = f.call("GET", "/pair/peers", { token: f.token(device) }).body as {
        groups: string[];
        peers: { deviceId: string }[];
      };
      assert.deepEqual(peers.groups, [G2]);
      assert.equal(peers.peers.length, 3);
    }
  });
});

describe("revocation", () => {
  it("removes a lost device and hands back the members to re-key", () => {
    const f = fixture();
    const a = newDevice();
    const b = newDevice();
    const c = newDevice();
    pair(f, a, b, G1);
    pair(f, a, c, G1);

    const response = f.call("POST", "/pair/revoke", {
      token: f.token(a),
      body: { device_id: b.deviceId },
    });
    assert.equal(response.status, 200);
    const body = response.body as { groupIds: string[]; members: { deviceId: string; kexPub: string }[] };
    assert.deepEqual(body.groupIds, [G1]);
    assert.deepEqual(body.members.map((m) => m.deviceId).sort(), [a.deviceId, c.deviceId].sort());
    assert.deepEqual(new Set(body.members.map((m) => m.kexPub)), new Set([a.kexPub, c.kexPub]));

    const aPeers = f.call("GET", "/pair/peers", { token: f.token(a) }).body as {
      peers: { deviceId: string }[];
    };
    assert.deepEqual(aPeers.peers.map((p) => p.deviceId), [c.deviceId]);
    // The revoked device can no longer authenticate into the group either.
    const bPeers = f.call("GET", "/pair/peers", { token: f.token(b) }).body as {
      peers: unknown[];
    };
    assert.deepEqual(bPeers.peers, []);
  });

  it("refuses to revoke self or a stranger", () => {
    const f = fixture();
    const a = newDevice();
    const b = newDevice();
    pair(f, a, b, G1);
    assert.equal(
      f.call("POST", "/pair/revoke", { token: f.token(a), body: { device_id: a.deviceId } }).status,
      400,
    );
    assert.equal(
      f.call("POST", "/pair/revoke", { token: f.token(a), body: { device_id: "f".repeat(32) } }).status,
      404,
    );
  });

  it("stops naming a revoked device as the group's key peer", () => {
    const f = fixture();
    const a = newDevice();
    const b = newDevice();
    pair(f, a, b, G1);

    // The group opened on A's code, so its key hangs off A and B.
    assert.equal(groupKeySeed(f.ctx.db, G1), a.deviceId);
    assert.equal(groupKeyPeer(f.ctx.db, G1), b.deviceId);

    const response = f.call("POST", "/pair/revoke", {
      token: f.token(a),
      body: { device_id: b.deviceId },
    });
    assert.equal(response.status, 200);

    // B is gone, so the group must stop naming it: the survivor that holds
    // the key has to hand it over like any other joiner.
    assert.equal(groupKeyPeer(f.ctx.db, G1), undefined);
    // A is still a member, so the seed pointer stays.
    assert.equal(groupKeySeed(f.ctx.db, G1), a.deviceId);
  });
});

describe("key delivery", () => {
  it("keeps a wrapped group key collectable until it is replaced or expires", () => {
    const f = fixture();
    const a = newDevice();
    const b = newDevice();
    pair(f, a, b, G1);
    const wrapped = { epk: "aa".repeat(32), nonce: "bb".repeat(6), ciphertext: "cc".repeat(16) };

    const sent = f.call("POST", "/pair/key", {
      token: f.token(a),
      body: { group_id: G1, deliveries: [{ device_id: b.deviceId, wrapped_key: wrapped }] },
    });
    assert.equal(sent.status, 204, JSON.stringify(sent.body));

    const collected = f.call("GET", "/pair/keys", { token: f.token(b) });
    assert.equal(collected.status, 200);
    const deliveries = (collected.body as {
      deliveries: { groupId: string; wrappedKey: unknown }[];
    }).deliveries;
    assert.equal(deliveries.length, 1);
    assert.equal(deliveries[0].groupId, G1);
    assert.deepEqual(deliveries[0].wrappedKey, wrapped);

    // Still there: the key is the group's, not a one-off ticket. A device
    // that was offline when it was handed over has to be able to pick it up
    // later — and a device that collected it can collect it again.
    const again = f.call("GET", "/pair/keys", { token: f.token(b) });
    assert.deepEqual(
      (again.body as { deliveries: unknown[] }).deliveries.map((d) => (d as { wrappedKey: unknown }).wrappedKey),
      [wrapped],
    );
    // Another device's deliveries are not this one's.
    assert.deepEqual(
      (f.call("GET", "/pair/keys", { token: f.token(a) }).body as { deliveries: unknown[] }).deliveries,
      [],
    );
  });

  it("replaces an older delivery with the newer one", () => {
    const f = fixture();
    const a = newDevice();
    const b = newDevice();
    pair(f, a, b, G1);
    const old = { epk: "aa".repeat(32), nonce: "bb".repeat(6), ciphertext: "cc".repeat(16) };
    const fresh = { epk: "dd".repeat(32), nonce: "ee".repeat(6), ciphertext: "ff".repeat(16) };
    f.call("POST", "/pair/key", {
      token: f.token(a),
      body: { group_id: G1, deliveries: [{ device_id: b.deviceId, wrapped_key: old }] },
    });
    f.now.value += 1_000;
    f.call("POST", "/pair/key", {
      token: f.token(a),
      body: { group_id: G1, deliveries: [{ device_id: b.deviceId, wrapped_key: fresh }] },
    });
    const collected = f.call("GET", "/pair/keys", { token: f.token(b) });
    const deliveries = (collected.body as {
      deliveries: { wrappedKey: unknown }[];
    }).deliveries;
    // One key, and it is the new one: the addressee must not have to choose.
    assert.equal(deliveries.length, 1);
    assert.deepEqual(deliveries[0].wrappedKey, fresh);
  });

  it("only lets members send keys, to members, and never to themselves", () => {
    const f = fixture();
    const a = newDevice();
    const b = newDevice();
    const stranger = newDevice();
    pair(f, a, b, G1);
    const wrapped = { epk: "00", nonce: "00", ciphertext: "00" };
    const send = (token: string, deviceId: string, groupId = G1) =>
      f.call("POST", "/pair/key", {
        token,
        body: { group_id: groupId, deliveries: [{ device_id: deviceId, wrapped_key: wrapped }] },
      });

    // A device outside the group cannot deliver into it.
    assert.equal(send(f.token(stranger), b.deviceId).status, 401);
    assert.equal(send(f.token(b), stranger.deviceId).status, 404);
    assert.equal(send(f.token(a), a.deviceId).status, 400);
    assert.equal(send(f.token(a), b.deviceId, G2).status, 403);
    assert.equal(f.call("POST", "/pair/key", { token: f.token(a), body: { group_id: G1 } }).status, 400);
  });

  it("prunes deliveries older than an hour", () => {
    const f = fixture();
    const a = newDevice();
    const b = newDevice();
    pair(f, a, b, G1);
    const wrapped = { epk: "00", nonce: "00", ciphertext: "00" };
    f.call("POST", "/pair/key", {
      token: f.token(a),
      body: { group_id: G1, deliveries: [{ device_id: b.deviceId, wrapped_key: wrapped }] },
    });
    f.now.value += 2 * 60 * 60;
    assert.deepEqual(
      (f.call("GET", "/pair/keys", { token: f.token(b) }).body as { deliveries: unknown[] }).deliveries,
      [],
    );
  });
});

describe("join rate limiting", () => {
  it("throttles a device that sprays codes", () => {
    const f = fixture({ claimRateLimit: { max: 3, windowSecs: 60 } });
    const a = newDevice();
    const attacker = newDevice();
    const statuses: number[] = [];
    for (let i = 0; i < 4; i += 1) {
      register(f, a, G1, `00000${i}`);
      statuses.push(f.call("POST", "/pair/join", { body: joinBody(attacker, `00000${i}`) }).status);
    }
    assert.deepEqual(statuses.slice(0, 3), [200, 200, 200]);
    assert.equal(statuses[3], 429);
    // The window slides.
    f.now.value += 61;
    register(f, a, G1, "000009");
    assert.equal(f.call("POST", "/pair/join", { body: joinBody(attacker, "000009") }).status, 200);
  });

  it("throttles a host that mints fresh device ids to spray codes", () => {
    const f = fixture({ claimRateLimit: { max: 3, windowSecs: 60 } });
    const a = newDevice();
    const statuses: number[] = [];
    for (let i = 0; i < 4; i += 1) {
      register(f, a, G1, `10000${i}`);
      statuses.push(
        f.call("POST", "/pair/join", {
          body: joinBody(newDevice(), `10000${i}`),
          remote: "203.0.113.7",
        }).status,
      );
    }
    assert.deepEqual(statuses, [200, 200, 200, 429]);
    // A different host is unaffected.
    register(f, a, G1, "100009");
    assert.equal(
      f.call("POST", "/pair/join", { body: joinBody(newDevice(), "100009"), remote: "198.51.100.9" })
        .status,
      200,
    );
  });
});

describe("http adapter", () => {
  let relay: ReturnType<typeof createRelay>;
  let base: string;
  const now = { value: 1_700_000_000 };

  before(async () => {
    relay = createRelay({ now: () => now.value });
    base = await relay.listen();
  });

  after(async () => {
    await relay.close();
  });

  it("pairs two devices over the wire", async () => {
    const a = newDevice();
    const b = newDevice();

    const opened = await fetch(`${base}/pair/register`, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        authorization: `Bearer ${relayJwt(a, REGISTER, now.value)}`,
      },
      body: JSON.stringify(registerBody(a, { groupId: G1, now: now.value })),
    });
    assert.equal(opened.status, 204);

    const joined = await fetch(`${base}/pair/join`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(joinBody(b, CODE)),
    });
    assert.equal(joined.status, 200);

    const peers = await fetch(`${base}/pair/peers`, {
      headers: { authorization: `Bearer ${relayJwt(b, RELAY, now.value)}` },
    });
    const body = (await peers.json()) as { peers: { deviceId: string }[] };
    assert.deepEqual(body.peers.map((p) => p.deviceId), [a.deviceId]);
  });

  it("rejects a non-JSON body rather than crashing", async () => {
    const response = await fetch(`${base}/pair/join`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: "not json",
    });
    assert.equal(response.status, 400);
  });

  it("answers an oversized body with 413 rather than dropping the socket", async () => {
    // The client has to be able to see this: a dropped socket looks like a
    // network failure, and the client retries the same body forever.
    const response = await fetch(`${base}/pair/join`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ code: "z".repeat(200 * 1024) }),
    });
    assert.equal(response.status, 413);
    const body = (await response.json()) as { error: string };
    assert.match(body.error, /too large/);
  });
});
