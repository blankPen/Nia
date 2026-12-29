// `digestRowsPublic` mirrors `digest_rows_public` in
// crates/doc/src/registry.rs. A client stores user content as plaintext and
// the relay stores its sealed envelope, so the cross-device digest leaves
// the private field VALUES out (names and clocks still count). The pinned
// value is asserted by the Rust test too; the two must not drift.

import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { digestRowsPublic, privateField } from "../src/registry-core.ts";

const row = (title: string) => ({
  kind: "chats",
  id: "c1",
  seq: 1,
  deleted: false,
  delHlc: null,
  fields: { id: "c1", deviceId: "dev-a", title },
  clocks: { title: "0000000170000000000-000000-dev-a" },
});

describe("digestRowsPublic", () => {
  it("ignores private field values but keeps everything else", () => {
    const plain = row("First chat");
    const sealed = row("nseal2:AAAA");
    assert.equal(digestRowsPublic([plain]), digestRowsPublic([sealed]));

    // Pinned with the Rust test `the_public_digest_ignores_private_field_values`.
    assert.equal(digestRowsPublic([plain]), "6aa5e4a8bbdf68b4");
  });

  it("still sees a change to a routing field", () => {
    const a = row("First chat");
    const b = { ...a, fields: { ...a.fields, deviceId: "dev-b" } };
    assert.notEqual(digestRowsPublic([a]), digestRowsPublic([b]));
  });

  it("agrees on a full table, whatever order it arrived in", () => {
    // Pinned with the Rust test `the_public_digest_agrees_on_a_full_table`.
    const rows = [
      {
        kind: "chats",
        id: "c1",
        seq: 1,
        deleted: false,
        delHlc: null,
        fields: {
          id: "c1",
          deviceId: "dev-a",
          title: "First chat",
          cwd: "/home/pz/prj",
        },
        clocks: {
          title: "0000000170000000000-000000-dev-a",
          cwd: "0000000170000000001-000000-dev-a",
        },
      },
      {
        kind: "chats",
        id: "c2",
        seq: 2,
        deleted: true,
        delHlc: "0000000170000000002-000000-dev-a",
        fields: { id: "c2", deviceId: "dev-a" },
        clocks: {},
      },
      {
        kind: "spaces",
        id: "s1",
        seq: 3,
        deleted: false,
        delHlc: null,
        fields: { id: "s1", name: "Prj", path: "/home/pz/prj" },
        clocks: { path: "0000000170000000003-000000-dev-a" },
      },
      {
        kind: "sessions",
        id: "x1",
        seq: 4,
        deleted: false,
        delHlc: null,
        fields: { id: "x1", waiting: true, backgroundTasks: ["t1"] },
        clocks: { waiting: "0000000170000000004-000000-dev-a" },
      },
    ];
    assert.equal(digestRowsPublic(rows), "4103b21c953f0031");
    assert.equal(digestRowsPublic([...rows].reverse()), "4103b21c953f0031");
  });

  it("leaves bots and botTickets private fields out of the digest", () => {
    const bot = (avatar: string) => ({
      kind: "bots",
      id: "bot_1",
      seq: 1,
      deleted: false,
      delHlc: null,
      fields: { id: "bot_1", deviceId: "dev-a", name: "Keeper", avatar },
      clocks: { name: "0000000170000000000-000000-dev-a", avatar: "0000000170000000001-000000-dev-a" },
    });
    assert.equal(digestRowsPublic([bot("preset:orbit")]), digestRowsPublic([bot("nseal2:AAAA")]));

    const ticket = (title: string) => ({
      kind: "botTickets",
      id: "bot_1/tk-7",
      seq: 1,
      deleted: false,
      delHlc: null,
      fields: { id: "tk-7", botId: "bot_1", deviceId: "dev-a", title, status: "running" },
      clocks: { title: "0000000170000000000-000000-dev-a" },
    });
    assert.equal(digestRowsPublic([ticket("Fix sync")]), digestRowsPublic([ticket("nseal2:AAAA")]));
  });
});

describe("privateField", () => {
  it("mirrors private_field in crates/doc for bots and botTickets", () => {
    for (const field of ["name", "soulSummary", "projects", "avatar"]) {
      assert.equal(privateField("bots", field), true, `bots.${field}`);
    }
    for (const field of ["id", "folder", "harness", "model", "homeChatId", "deviceId", "updatedAt"]) {
      assert.equal(privateField("bots", field), false, `bots.${field}`);
    }
    for (const field of ["title", "alias"]) {
      assert.equal(privateField("botTickets", field), true, `botTickets.${field}`);
    }
    for (const field of ["id", "botId", "number", "status", "needKind", "workerChatId", "updatedAt", "deviceId"]) {
      assert.equal(privateField("botTickets", field), false, `botTickets.${field}`);
    }
    for (const field of ["day", "agent", "model", "inputTokens", "outputTokens", "tokens"]) {
      assert.equal(privateField("usageDays", field), true, `usageDays.${field}`);
    }
    for (const field of ["deviceId"]) {
      assert.equal(privateField("usageDays", field), false, `usageDays.${field}`);
    }
  });
});
