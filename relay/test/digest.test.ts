// `digestRowsPublic` mirrors `digest_rows_public` in
// crates/doc/src/registry.rs. A client stores user content as plaintext and
// the relay stores its sealed envelope, so the cross-device digest leaves
// the private field VALUES out (names and clocks still count). The pinned
// value is asserted by the Rust test too; the two must not drift.

import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { digestRows, digestRowsPublic } from "../src/registry-core.ts";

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
    assert.notEqual(digestRows([plain]), digestRows([sealed]));

    // Pinned with the Rust test `the_public_digest_ignores_private_field_values`.
    assert.equal(digestRowsPublic([plain]), "6aa5e4a8bbdf68b4");
  });

  it("still sees a change to a routing field", () => {
    const a = row("First chat");
    const b = { ...a, fields: { ...a.fields, deviceId: "dev-b" } };
    assert.notEqual(digestRowsPublic([a]), digestRowsPublic([b]));
  });
});
