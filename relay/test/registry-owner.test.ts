// A device that leaves the group and comes back takes its own rows with it.
//
// The registry holds CURRENT STATE: a row belongs to the device that wrote
// it, and the `deviceId` field says so (it is not sealed — the relay routes
// rows by it). Removing a device from a group tombstones its rows, so the
// group stops listing the work of a machine that is gone.
//
// But "gone" is not "erased": the rows were never the group's to throw away.
// When the device joins the group again, its rows are its own again — and
// nobody else's rows move.

import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { openDatabase } from "../src/db.ts";
import { createRelay } from "../src/server.ts";
import { joinBody, newDevice, registerBody, relayJwt, type TestDevice } from "./device.ts";

let clock = Math.floor(Date.now() / 1000);
let base = "";

async function call(
  method: string,
  path: string,
  options: { body?: unknown; device?: TestDevice; audience?: string } = {},
): Promise<{ status: number; body: any }> {
  const headers: Record<string, string> = { "content-type": "application/json" };
  if (options.device !== undefined) {
    headers.authorization = `Bearer ${relayJwt(options.device, options.audience ?? "relay", clock)}`;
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

function hlc(device: TestDevice, counter: number, at: number): string {
  return `${String(at * 1000).padStart(13, "0")}-${String(counter).padStart(6, "0")}-${device.deviceId.slice(0, 8)}`;
}

async function push(device: TestDevice, groupId: string, ops: unknown[]): Promise<void> {
  const response = await call("POST", `/registry/${groupId}/push`, {
    device,
    body: { batch: `b-${Math.random().toString(16).slice(2)}`, ops },
  });
  assert.equal(response.status, 200, JSON.stringify(response.body));
}

async function rows(device: TestDevice, groupId: string): Promise<any[]> {
  const response = await call("GET", `/registry/${groupId}/rows?since=0`, { device });
  assert.equal(response.status, 200, JSON.stringify(response.body));
  return response.body.rows as any[];
}

async function pair(a: TestDevice, b: TestDevice, groupId: string, code: string): Promise<void> {
  const registered = await call("POST", "/pair/register", {
    device: a,
    audience: "relay-register",
    body: registerBody(a, { groupId, now: clock, code, name: "host" }),
  });
  assert.equal(registered.status, 204, JSON.stringify(registered.body));
  const joined = await call("POST", "/pair/join", { body: joinBody(b, code, { name: "guest" }) });
  assert.equal(joined.status, 200, JSON.stringify(joined.body));
}

describe("a row belongs to the device that wrote it", () => {
  it("comes back with its owner, and stays gone for everyone else", async () => {
    const relay = createRelay({ db: openDatabase(":memory:"), now: () => clock });
    base = await relay.listen();
    try {
      const groupId = "aaaa0000000000000000000000000001";
      const host = newDevice();
      const guest = newDevice();
      const stranger = newDevice();

      await pair(host, guest, groupId, "472913");

      // The guest works in the group: its row is the guest's.
      const oldHlc = hlc(guest, 0, clock);
      await push(guest, groupId, [
        {
          kind: "sessions",
          id: "sess-guest",
          op: "upsert",
          hlc: oldHlc,
          set: { title: "guest work", deviceId: guest.deviceId },
        },
      ]);
      assert.equal((await rows(host, groupId)).filter((row) => row.deleted !== true).length, 1);

      // The host removes the guest: the group stops listing its work.
      clock += 10;
      const revoked = await call("POST", "/pair/revoke", {
        device: host,
        body: { device_id: guest.deviceId },
      });
      assert.equal(revoked.status, 200, JSON.stringify(revoked.body));
      const tombstone = (await rows(host, groupId))[0]!;
      assert.equal(tombstone.deleted, true, "the row is tombstoned");
      assert.equal(
        tombstone.fields.deviceId,
        guest.deviceId,
        "and it still says whose it was",
      );
      assert.equal(
        (await rows(host, groupId)).filter((row) => row.deleted !== true).length,
        0,
        "the group lists no work of the machine that is gone",
      );

      // The guest joins the group again.
      clock += 10;
      await pair(host, guest, groupId, "472914");

      // Its rows come back with it — no push needed: the rows were the
      // guest's, and the guest is here again.
      const back = (await rows(host, groupId))[0]!;
      assert.equal(back.deleted, false, "the row is back");
      assert.equal(back.fields.title, "guest work", "with its content");

      // And it stays back when the guest pushes it again with the clock it
      // wrote it with the first time.
      clock += 10;
      await push(guest, groupId, [
        {
          kind: "sessions",
          id: "sess-guest",
          op: "upsert",
          hlc: oldHlc,
          set: { title: "guest work", deviceId: guest.deviceId },
        },
      ]);
      const revived = (await rows(host, groupId))[0]!;
      assert.equal(revived.deleted, false, "the row is back");
      assert.equal(revived.fields.title, "guest work", "with its content");

      // Nobody else may take it: a tombstone is not a free-for-all.
      clock += 10;
      const removed = await call("POST", "/pair/revoke", {
        device: host,
        body: { device_id: guest.deviceId },
      });
      assert.equal(removed.status, 200, JSON.stringify(removed.body));
      await pair(host, stranger, groupId, "472915");
      await push(stranger, groupId, [
        {
          kind: "sessions",
          id: "sess-guest",
          op: "upsert",
          hlc: oldHlc,
          set: { title: "not the guest's", deviceId: stranger.deviceId },
        },
      ]);
      const stolen = (await rows(host, groupId))[0]!;
      assert.equal(stolen.deleted, true, "another device cannot claim the row");
      assert.equal(stolen.fields.title, "guest work", "and it learns nothing new of it");
    } finally {
      await relay.close();
    }
  });

  it("leaves a row the device deleted alone", async () => {
    const relay = createRelay({ db: openDatabase(":memory:"), now: () => clock });
    base = await relay.listen();
    try {
      const groupId = "bbbb0000000000000000000000000001";
      const host = newDevice();
      const guest = newDevice();
      await pair(host, guest, groupId, "472913");

      // The guest writes a row, and then deletes it: that one is gone for
      // good, and coming back does not bring it back.
      clock += 10;
      const written = hlc(guest, 0, clock);
      await push(guest, groupId, [
        {
          kind: "sessions",
          id: "sess-guest",
          op: "upsert",
          hlc: written,
          set: { title: "guest work", deviceId: guest.deviceId },
        },
      ]);
      clock += 10;
      await push(guest, groupId, [
        { kind: "sessions", id: "sess-guest", op: "delete", hlc: hlc(guest, 1, clock) },
      ]);
      assert.equal((await rows(host, groupId))[0]!.deleted, true, "the row is deleted");

      // The guest is removed and comes back.
      clock += 10;
      await call("POST", "/pair/revoke", { device: host, body: { device_id: guest.deviceId } });
      clock += 10;
      await pair(host, guest, groupId, "472914");

      const after = (await rows(host, groupId))[0]!;
      assert.equal(
        after.deleted,
        true,
        "a row the device deleted stays deleted: the group tombstoned it, not the removal",
      );
    } finally {
      await relay.close();
    }
  });
});
