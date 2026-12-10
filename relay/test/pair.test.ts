// The relay's pairing protocol: device auth, match codes, and the /pair/* API.

import assert from "node:assert/strict";
import { randomBytes } from "node:crypto";
import { mkdtempSync, rmSync, statSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, before, describe, it } from "node:test";
import { groupKeyPeer, groupKeySeed, openDatabase } from "../src/db.ts";
import {
  handlePairRequest,
  resetClaimLimiter,
  MAX_OPEN_CODES,
  type PairContext,
  type Request,
  type Response,
} from "../src/pair-routes.ts";
import { createRelay } from "../src/server.ts";
import { matchCodeVerifier, loadPepper, pepperedVerifier } from "../src/pair-code.ts";
import {
  joinBody,
  matchSalt,
  matchVerifier,
  newDevice,
  registerBody,
  relayJwt,
  rotateKex,
  type TestDevice,
} from "./device.ts";

const RELAY = "relay";
const REGISTER = "relay-register";
const G1 = "11".repeat(16);
const G2 = "22".repeat(16);
const G3 = "33".repeat(16);
const CODE = "472913";

/** A distinct, well-formed group id, for tests that need one per code. */
function nthGroup(n: number): string {
  return n.toString(16).padStart(32, "0");
}

interface Fixture {
  ctx: PairContext;
  now: { value: number };
  /** The relay's pepper: the secret that keys the stored verifiers. */
  pepper: Buffer;
  call(method: string, path: string, options?: { body?: unknown; token?: string; remote?: string }): Response;
  token(device: TestDevice): string;
}

function fixture(overrides: Partial<PairContext> = {}): Fixture {
  const db = openDatabase(":memory:");
  resetClaimLimiter(db);
  const now = { value: 1_700_000_000 };
  const pepper = randomBytes(32);
  const ctx: PairContext = { db, now: () => now.value, pepper, ...overrides };
  const token = (device: TestDevice) => relayJwt(device, RELAY, now.value);
  return {
    ctx,
    now,
    pepper,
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
      const body = (await response.json()) as { ok: boolean; service: string; version: string };
      assert.equal(body.ok, true);
      assert.equal(body.service, "nia-relay");
      // The build that answers is part of the health check: a stale relay
      // is the first thing to rule out when a new client cannot pair.
      assert.match(body.version, /^\d+\.\d+\.\d+/);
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

  it("puts a token in front of the metrics when the operator sets one", async () => {
    const relay = createRelay({ now: () => 1_700_000_000, metricsToken: "s3cret" });
    const base = await relay.listen();
    try {
      const anonymous = await fetch(`${base}/metrics`);
      assert.equal(anonymous.status, 401);

      const wrong = await fetch(`${base}/metrics`, {
        headers: { authorization: "Bearer nope" },
      });
      assert.equal(wrong.status, 401);

      const allowed = await fetch(`${base}/metrics`, {
        headers: { authorization: "Bearer s3cret" },
      });
      assert.equal(allowed.status, 200);
      const body = (await allowed.json()) as Record<string, unknown>;
      assert.equal(body.ok, true);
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
    const receipt = joined.body as { needsKey: boolean; peerKexPub: string };
    assert.equal(receipt.needsKey, true);
    assert.equal(receipt.peerKexPub, "", "no peer to name: never null, which would not decode");

    // A lost answer replays the same receipt, needsKey included.
    const again = f.call("POST", "/pair/join", { body: joinBody(c, "112233") });
    assert.equal(again.status, 200);
    assert.deepEqual(again.body, joined.body);
  });
});

describe("key attestation", () => {
  /** How many join tickets are open: an attestation must not mint one. */
  function openCodes(f: Fixture): number {
    const row = f.ctx.db
      .prepare("SELECT COUNT(*) AS n FROM pair_code WHERE used_at IS NULL")
      .get() as { n: number };
    return row.n;
  }

  it("publishes a missing attestation without opening a code", () => {
    const f = fixture();
    const a = newDevice();
    register(f, a, G1);
    // A device that paired before attestations existed: the row has none.
    f.ctx.db.prepare("UPDATE device SET kex_sig = NULL WHERE id = ?").run(a.deviceId);
    const codes = openCodes(f);

    const rotated = rotateKex(a);
    const response = f.call("POST", "/pair/attest", { token: f.token(a), body: rotated });
    assert.equal(response.status, 200, JSON.stringify(response.body));

    const row = f.ctx.db
      .prepare("SELECT kex_pub, kex_sig FROM device WHERE id = ?")
      .get(a.deviceId) as { kex_pub: string; kex_sig: string };
    assert.equal(row.kex_pub, rotated.kex_pub);
    assert.equal(row.kex_sig, rotated.kex_sig);
    assert.equal(openCodes(f), codes, "no join ticket came with it");
  });

  it("refuses an attestation another key signed", () => {
    const f = fixture();
    const a = newDevice();
    const b = newDevice();
    register(f, a, G1);
    const response = f.call("POST", "/pair/attest", { token: f.token(a), body: rotateKex(b) });
    assert.equal(response.status, 400);
  });

  it("takes only the device's own bearer", () => {
    const f = fixture();
    const a = newDevice();
    register(f, a, G1);
    const response = f.call("POST", "/pair/attest", { body: rotateKex(a) });
    assert.equal(response.status, 401);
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

  it("refuses a code that is not the right number of digits", () => {
    const f = fixture();
    const b = newDevice();
    assert.equal(f.call("POST", "/pair/join", { body: joinBody(b, "12345") }).status, 400);
    assert.equal(f.call("POST", "/pair/join", { body: joinBody(b, "abcdef") }).status, 400);
    // Twelve digits is neither the new width nor the legacy one.
    assert.equal(f.call("POST", "/pair/join", { body: joinBody(b, "123456789012") }).status, 400);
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
    // What the table holds is the client's stretched code keyed by the
    // relay's pepper — not the stretched code itself.
    assert.equal(rows[0].verifier.length, 64);
    assert.notEqual(rows[0].verifier, matchVerifier(CODE, matchSalt()));
    assert.equal(
      rows[0].verifier,
      pepperedVerifier(f.pepper, matchCodeVerifier(CODE, matchSalt())),
    );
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

  it("keeps the group's key when a merge would otherwise rotate it", () => {
    const f = fixture();
    const a = newDevice();
    const b = newDevice();
    const c = newDevice();
    const d = newDevice();
    // The group the code opens sorts before the joiner's own group, so the
    // merge lands on a group that has no key of its own.
    const opened = "00".repeat(16);
    const joined = "ff".repeat(16);

    // C and D are already a pair: their group has a key, agreed between them.
    register(f, c, joined, "111111");
    assert.equal(
      f.call("POST", "/pair/join", { body: joinBody(d, "111111") }).status,
      200,
    );
    assert.equal(groupKeySeed(f.ctx.db, joined), c.deviceId);
    assert.equal(groupKeyPeer(f.ctx.db, joined), d.deviceId);

    // A opens a group and shows a code; C types it.
    register(f, a, opened, "222222");
    const response = f.call("POST", "/pair/join", { body: joinBody(c, "222222") });
    assert.equal(response.status, 200, JSON.stringify(response.body));
    const body = response.body as { groupId: string; needsKey: boolean };
    assert.equal(body.groupId, opened, "the smaller id survives");

    // The merged group keeps the key C and D agreed: their rows are sealed
    // under it, and a fresh key would have left them unreadable — to them.
    assert.equal(groupKeySeed(f.ctx.db, opened), c.deviceId);
    assert.equal(groupKeyPeer(f.ctx.db, opened), d.deviceId);
    // C is one of the two that key was agreed with, so it can agree it again
    // with D: the relay says who the other end is. Telling C to wait for a
    // hand-over would be telling the holder of the key to wait for it.
    assert.equal(body.needsKey, false);
    assert.equal(
      (response.body as { peerKexPub: string }).peerKexPub,
      d.kexPub,
      "the other end of the pair is named, so the key can be agreed again"
    );
  });

  it("hands the group key to a newcomer when the named key peer left", () => {
    const f = fixture();
    const a = newDevice();
    const b = newDevice();
    const c = newDevice();

    // A and B open a group and agree a key: the group names them as the
    // pair. B then leaves — revoked — so the group points at a device that
    // is not in it any more.
    pair(f, a, b, G1);
    assert.equal(groupKeyPeer(f.ctx.db, G1), b.deviceId);

    // B's membership is gone without the group being told: the row is
    // simply not there any more (a database that lost rows, a member that
    // was removed by hand).
    f.ctx.db.prepare("DELETE FROM member WHERE device_id = ?").run(b.deviceId);

    // A shows a code; C types it. The group has a key — A and B agreed it,
    // and A still holds it — so C is told to wait for a member to hand it
    // over. C must NOT be given a key of its own: the group's rows are
    // sealed under the key A and B agreed, and a second key would leave
    // every one of them unreadable for the whole group.
    register(f, a, G1, "333333");
    const response = f.call("POST", "/pair/join", { body: joinBody(c, "333333") });
    assert.equal(response.status, 200, JSON.stringify(response.body));
    const body = response.body as { needsKey: boolean; peerKexPub: string };
    assert.equal(body.needsKey, true, "a member holds the key and hands it over");
    assert.equal(body.peerKexPub, "", "there is no key to agree with C");
  });

  it("keeps the group's key when both ends of the pair are gone", () => {
    const f = fixture();
    const a = newDevice();
    const b = newDevice();
    const c = newDevice();

    // A and B open a group and agree a key: the group names them as the
    // pair.
    pair(f, a, b, G1);
    assert.equal(groupKeyPeer(f.ctx.db, G1), b.deviceId);

    // A shows a code before it goes, so a newcomer can still use it.
    register(f, a, G1, "333333");

    // Both of them are gone: the pair that could agree the key is not in
    // the group any more.
    f.ctx.db.prepare("DELETE FROM member WHERE device_id = ?").run(b.deviceId);
    f.ctx.db.prepare("DELETE FROM member WHERE device_id = ?").run(a.deviceId);

    const response = f.call("POST", "/pair/join", { body: joinBody(c, "333333") });
    assert.equal(response.status, 200, JSON.stringify(response.body));
    const body = response.body as { needsKey: boolean; peerKexPub: string };
    // The group has a key, and the rows in its rooms are sealed with it.
    // A newcomer cannot agree that key — nobody can — but the group must
    // not be given a second one either: two keys in one group means two
    // sets of rows that no single key opens, and the group's history turns
    // into noise. So the newcomer waits for a member to hand the key over.
    assert.equal(body.needsKey, true, "the group keeps its one key");
    assert.equal(body.peerKexPub, "", "there is no key to agree with C");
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

  it("lets a device leave every group, and keeps its rows", () => {
    const f = fixture();
    const a = newDevice();
    const b = newDevice();
    pair(f, a, b, G1);
    // A row A wrote, in the group.
    f.ctx.db
      .prepare(
        `INSERT INTO registry_row (group_id, kind, id, seq, deleted, del_hlc, fields, clocks)
         VALUES (?, 'chats', 'chat-a', 1, 0, NULL, ?, ?)`,
      )
      .run(G1, JSON.stringify({ deviceId: a.deviceId }), JSON.stringify({ deviceId: "1-0-x" }));

    // A leaves on its own — the counterpart of being revoked.
    const response = f.call("POST", "/pair/leave", { token: f.token(a) });
    assert.equal(response.status, 200);
    assert.deepEqual((response.body as { groupIds: string[] }).groupIds, [G1]);

    // The group is B's now; A is no longer a member.
    const bPeers = f.call("GET", "/pair/peers", { token: f.token(b) }).body as {
      peers: { deviceId: string }[];
    };
    assert.deepEqual(bPeers.peers, [], "A is out of the group");

    // Leaving is not a delete: A's row stays, untombstoned.
    const row = f.ctx.db
      .prepare("SELECT deleted FROM registry_row WHERE group_id = ? AND kind = 'chats' AND id = ?")
      .get(G1, "chat-a") as { deleted: number } | undefined;
    assert.equal(row?.deleted, 0, "the device's row is kept, not tombstoned");

    // Leaving again is the same answer, not an error.
    const again = f.call("POST", "/pair/leave", { token: f.token(a) });
    assert.equal(again.status, 200);
    assert.deepEqual((again.body as { groupIds: string[] }).groupIds, []);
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

describe("group membership", () => {
  it("refuses to write an outsider into an existing group", () => {
    const f = fixture();
    const a = newDevice();
    register(f, a, G1);
    // Anyone who learns a group id (a revoked device keeps it; room URLs
    // carry it into access logs) could otherwise add itself, and the
    // members would hand it the group key on their next sync.
    const outsider = newDevice();
    const response = f.call("POST", "/pair/register", {
      token: relayJwt(outsider, REGISTER, f.now.value),
      body: registerBody(outsider, { groupId: G1, now: f.now.value, code: "111111" }),
    });
    assert.equal(response.status, 403, JSON.stringify(response.body));
    const peers = (f.call("GET", "/pair/peers", { token: f.token(a) }).body as {
      peers: { deviceId: string }[];
    }).peers;
    assert.deepEqual(peers.map((p) => p.deviceId), []);
  });

  it("keeps a revoked device out when it re-registers", () => {
    const f = fixture();
    const a = newDevice();
    const b = newDevice();
    pair(f, a, b, G1);
    assert.equal(
      f.call("POST", "/pair/revoke", { token: f.token(a), body: { device_id: b.deviceId } }).status,
      200,
    );
    // Re-registering used to clear the revocation tombstone and put the
    // device back in the group — and a member would then wrap the current
    // key to it.
    const response = f.call("POST", "/pair/register", {
      token: relayJwt(b, REGISTER, f.now.value),
      body: registerBody(b, { groupId: G1, now: f.now.value, code: "111111" }),
    });
    assert.equal(response.status, 403, JSON.stringify(response.body));
  });

  it("lets a member mint another code in its own group", () => {
    const f = fixture();
    const a = newDevice();
    const b = newDevice();
    pair(f, a, b, G1);
    // B is paired, so its next code names the shared group, not a new one.
    register(f, b, G1, "555555");
    const c = newDevice();
    const joined = f.call("POST", "/pair/join", { body: joinBody(c, "555555") });
    assert.equal(joined.status, 200, JSON.stringify(joined.body));
    assert.equal((joined.body as { needsKey: boolean }).needsKey, true);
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

  it("stops handing a revoked device the key it was revoked from", () => {
    const f = fixture();
    const a = newDevice();
    const b = newDevice();
    pair(f, a, b, G1);
    const wrapped = { epk: "00", nonce: "00", ciphertext: "00" };
    f.call("POST", "/pair/key", {
      token: f.token(a),
      body: { group_id: G1, deliveries: [{ device_id: b.deviceId, wrapped_key: wrapped }] },
    });
    // A delivery still pending when B is revoked is exactly the one a
    // revoked device would otherwise collect for the rest of the hour — and
    // that key opens every row still sitting in the relay.
    assert.equal(
      f.call("POST", "/pair/revoke", { token: f.token(a), body: { device_id: b.deviceId } }).status,
      200,
    );
    assert.deepEqual(
      (f.call("GET", "/pair/keys", { token: f.token(b) }).body as { deliveries: unknown[] }).deliveries,
      [],
    );
  });

  it("refuses to open more codes than the lookup budget allows", () => {
    const f = fixture();
    // Each open code costs a PBKDF2 per join attempt; the cap bounds it.
    // Every code opens its own group: a group is opened once, by one device.
    for (let i = 0; i < MAX_OPEN_CODES; i += 1) {
      register(f, newDevice(), nthGroup(i), String(i).padStart(6, "0"));
    }
    const extra = newDevice();
    const body = registerBody(extra, { groupId: nthGroup(MAX_OPEN_CODES), now: f.now.value, code: "999999" });
    const response = f.call("POST", "/pair/register", {
      token: relayJwt(extra, REGISTER, f.now.value),
      body,
    });
    assert.equal(response.status, 503, JSON.stringify(response.body));
  });

  it("frees a slot when an open code expires", () => {
    const f = fixture();
    for (let i = 0; i < MAX_OPEN_CODES; i += 1) {
      register(f, newDevice(), nthGroup(i), String(i).padStart(6, "0"));
    }
    f.now.value += 601;
    register(f, newDevice(), nthGroup(MAX_OPEN_CODES), "999999");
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

  it("counts a wrong guess against the throttle", () => {
    // The lookup itself costs a PBKDF2 per open code. If only accepted joins
    // spent budget, an unauthenticated caller could guess code after code
    // (and keep the relay's single thread busy) for free.
    const f = fixture({ claimRateLimit: { max: 3, windowSecs: 60 } });
    register(f, newDevice(), G1);
    const statuses: number[] = [];
    for (const guess of ["111111", "222222", "333333", "444444"]) {
      statuses.push(
        f.call("POST", "/pair/join", {
          body: joinBody(newDevice(), guess),
          remote: "203.0.113.10",
        }).status,
      );
    }
    assert.deepEqual(statuses, [404, 404, 404, 429]);
  });
});

describe("key-agreement key attestation", () => {
  it("refuses a kex key the device did not sign", () => {
    // The group key is X25519 over the two kex keys. A relay that can hand
    // over a kex key of its own choosing can derive the key on both sides and
    // read everything, so the key a device presents must be one its signing
    // key vouches for.
    const f = fixture();
    const a = newDevice();
    register(f, a, G1);
    const b = newDevice();
    const madeUp = newDevice();
    const forged = { ...joinBody(b, CODE), kex_pub: madeUp.kexPub };
    assert.equal(f.call("POST", "/pair/join", { body: forged }).status, 400);
    // The genuinely attested key still joins.
    assert.equal(f.call("POST", "/pair/join", { body: joinBody(b, CODE) }).status, 200);
  });

  it("refuses a signature made by another device", () => {
    const f = fixture();
    const a = newDevice();
    const other = newDevice();
    const body = {
      ...registerBody(a, { groupId: G1, now: f.now.value }),
      kex_sig: other.kexSig,
    };
    const response = f.call("POST", "/pair/register", {
      token: relayJwt(a, REGISTER, f.now.value),
      body,
    });
    assert.equal(response.status, 400, JSON.stringify(response.body));
  });

  it("hands the opener's attested key to the joiner", () => {
    const f = fixture();
    const a = newDevice();
    register(f, a, G1);
    const b = newDevice();
    const joined = f.call("POST", "/pair/join", { body: joinBody(b, CODE) });
    const body = joined.body as {
      peerKexPub: string;
      peerKexSig: string;
      peerSignPub: string;
    };
    assert.equal(body.peerKexPub, a.kexPub);
    assert.equal(body.peerKexSig, a.kexSig);
    assert.equal(body.peerSignPub, a.signPub);
  });

  it("serves each peer's attested key", () => {
    const f = fixture();
    const a = newDevice();
    const b = newDevice();
    pair(f, a, b, G1);
    const peers = f.call("GET", "/pair/peers", { token: f.token(b) }).body as {
      peers: { deviceId: string; signPub: string; kexPub: string; kexSig: string }[];
    };
    const seen = peers.peers.find((peer) => peer.deviceId === a.deviceId);
    assert.equal(seen?.kexPub, a.kexPub);
    assert.equal(seen?.kexSig, a.kexSig);
    assert.equal(seen?.signPub, a.signPub);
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

describe("the pepper", () => {
  it("leaves the database with no way to check a guess", () => {
    // Two relays, the same code, the same salt, two peppers: the tables
    // hold different things. Neither is the client's stretched code, so
    // whoever holds a table has nothing they can recompute to test a
    // candidate against — there is no oracle, and a six-digit code space
    // stops being enumerable.
    const one = fixture();
    const two = fixture();
    const a = newDevice();
    register(one, a, G1);
    register(two, a, G1);
    const stored = (f: Fixture): string =>
      (f.ctx.db.prepare("SELECT verifier FROM pair_code").all() as { verifier: string }[])[0]
        .verifier;
    assert.notEqual(stored(one), stored(two));
    assert.notEqual(stored(one), matchVerifier(CODE, matchSalt()));
    // The pepper is the whole difference: with it, the row is checkable.
    assert.equal(stored(one), pepperedVerifier(one.pepper, matchCodeVerifier(CODE, matchSalt())));
  });

  it("is what lets a code be joined at all", () => {
    const f = fixture();
    const a = newDevice();
    const b = newDevice();
    register(f, a, G1);
    const joined = f.call("POST", "/pair/join", { body: joinBody(b, CODE) });
    assert.equal(joined.status, 200, JSON.stringify(joined.body));
  });

  it("is made once and kept, so codes survive a restart", () => {
    const dir = mkdtempSync(join(tmpdir(), "nia-relay-"));
    const file = join(dir, "relay.pepper");
    try {
      const first = loadPepper({ file });
      assert.equal(first.file, file);
      assert.equal(first.pepper.length, 32);
      // The file is not in the data directory's backup by accident: it is
      // 0600, and a second relay finds the same pepper rather than making
      // a new one (a new pepper would orphan every open code).
      assert.equal(statSync(file).mode & 0o777, 0o600);
      const second = loadPepper({ file });
      assert.deepEqual(second.pepper, first.pepper);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("comes from the environment when it is set", () => {
    const hexPepper = "ab".repeat(32);
    const previous = process.env.NIA_RELAY_PEPPER;
    process.env.NIA_RELAY_PEPPER = hexPepper;
    try {
      const loaded = loadPepper({});
      assert.equal(loaded.pepper.toString("hex"), hexPepper);
    } finally {
      if (previous === undefined) delete process.env.NIA_RELAY_PEPPER;
      else process.env.NIA_RELAY_PEPPER = previous;
    }
  });
});
