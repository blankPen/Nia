// The self-updater's pure pieces: version ordering, interval parsing, npm
// install detection, and one check/update cycle (with the network and the
// `npm` spawn injected away).

import assert from "node:assert/strict";
import { test } from "node:test";
import {
  compareVersions,
  isNpmInstall,
  npmPrefix,
  parseInterval,
  updateToLatest,
} from "../src/updater.ts";

test("compareVersions orders x.y.z and a prerelease below its release", () => {
  assert.equal(compareVersions("0.4.0", "0.4.0"), 0);
  assert.equal(compareVersions("0.4.0", "0.5.0"), -1);
  assert.equal(compareVersions("0.5.0", "0.4.0"), 1);
  assert.equal(compareVersions("0.4.0", "0.4.1"), -1);
  assert.equal(compareVersions("0.9.9", "0.10.0"), -1);
  assert.equal(compareVersions("1.0.0", "0.999.999"), 1);
  assert.equal(compareVersions("0.5.0-rc.1", "0.5.0"), -1);
  assert.equal(compareVersions("0.5.0", "0.5.0-rc.1"), 1);
});

test("parseInterval reads seconds, minutes, hours, days, and bare seconds", () => {
  assert.equal(parseInterval("30s"), 30);
  assert.equal(parseInterval("5m"), 300);
  assert.equal(parseInterval("6h"), 21600);
  assert.equal(parseInterval("1d"), 86400);
  assert.equal(parseInterval("3600"), 3600);
  assert.equal(parseInterval(" 12 h "), 43200);
  assert.equal(parseInterval("nope"), null);
  assert.equal(parseInterval(""), null);
});

test("isNpmInstall only matches a copy inside node_modules/nia-relay", () => {
  assert.equal(
    isNpmInstall("/usr/local/lib/node_modules/nia-relay/dist/bin/nia-relay.js"),
    true,
  );
  assert.equal(
    isNpmInstall("/home/nia/.nvm/v22/lib/node_modules/nia-relay/dist/bin/nia-relay.js"),
    true,
  );
  assert.equal(isNpmInstall("/home/me/nia/relay/bin/nia-relay.ts"), false);
});

test("updateToLatest reports up-to-date without installing", async () => {
  const installed: string[] = [];
  const result = await updateToLatest({
    current: "0.5.0",
    entry: "/usr/lib/node_modules/nia-relay/dist/bin/nia-relay.js",
    fetchLatest: async () => "0.5.0",
    runInstall: async (to) => {
      installed.push(to);
    },
  });
  assert.deepEqual(result, { status: "up-to-date", current: "0.5.0", latest: "0.5.0" });
  assert.deepEqual(installed, []);
});

test("updateToLatest installs the newer npm version on an npm copy", async () => {
  const installed: string[] = [];
  const result = await updateToLatest({
    current: "0.4.0",
    entry: "/usr/lib/node_modules/nia-relay/dist/bin/nia-relay.js",
    fetchLatest: async () => "0.6.0",
    runInstall: async (to) => {
      installed.push(to);
    },
  });
  assert.deepEqual(result, { status: "updated", current: "0.4.0", latest: "0.6.0" });
  assert.deepEqual(installed, ["0.6.0"]);
});

test("updateToLatest leaves a source checkout alone", async () => {
  const installed: string[] = [];
  const result = await updateToLatest({
    current: "0.4.0",
    entry: "/home/me/nia/relay/bin/nia-relay.ts",
    fetchLatest: async () => "0.6.0",
    runInstall: async (to) => {
      installed.push(to);
    },
  });
  assert.deepEqual(result, { status: "checkout", current: "0.4.0", latest: "0.6.0" });
  assert.deepEqual(installed, []);
});

test("updateToLatest reports an unreachable registry, not a crash", async () => {
  const result = await updateToLatest({
    current: "0.4.0",
    entry: "/usr/lib/node_modules/nia-relay/dist/bin/nia-relay.js",
    fetchLatest: async () => null,
  });
  assert.deepEqual(result, { status: "offline", current: "0.4.0" });
});

test("updateToLatest surfaces an install failure", async () => {
  const result = await updateToLatest({
    current: "0.4.0",
    entry: "/usr/lib/node_modules/nia-relay/dist/bin/nia-relay.js",
    fetchLatest: async () => "0.6.0",
    runInstall: async () => {
      throw new Error("EACCES: permission denied");
    },
  });
  assert.equal(result.status, "install-failed");
  if (result.status !== "install-failed") return;
  assert.equal(result.latest, "0.6.0");
  assert.match(result.error ?? "", /EACCES/);
});

test("updateToLatest --check reports newer without installing", async () => {
  const installed: string[] = [];
  const result = await updateToLatest({
    current: "0.4.0",
    entry: "/usr/lib/node_modules/nia-relay/dist/bin/nia-relay.js",
    install: false,
    fetchLatest: async () => "0.6.0",
    runInstall: async (to) => {
      installed.push(to);
    },
  });
  assert.deepEqual(result, { status: "update-available", current: "0.4.0", latest: "0.6.0" });
  assert.deepEqual(installed, []);
});

test("npmPrefix reads the prefix the running copy is installed under", () => {
  assert.equal(
    npmPrefix("/usr/local/lib/node_modules/nia-relay/dist/bin/nia-relay.js"),
    "/usr/local",
  );
  assert.equal(
    npmPrefix("/home/nia/.nvm/versions/node/v22.18.0/lib/node_modules/nia-relay/dist/bin/nia-relay.js"),
    "/home/nia/.nvm/versions/node/v22.18.0",
  );
  assert.equal(
    npmPrefix("/opt/nia/node_modules/nia-relay/dist/bin/nia-relay.js"),
    "/opt/nia",
  );
  assert.equal(npmPrefix("/home/me/nia/relay/dist/bin/nia-relay.js"), null);
});

test("the install goes into the running copy's prefix, not the caller's default", async () => {
  const seen: { to: string; prefix?: string }[] = [];
  const result = await updateToLatest({
    current: "0.4.0",
    entry: "/usr/local/lib/node_modules/nia-relay/dist/bin/nia-relay.js",
    fetchLatest: async () => "0.6.0",
    runInstall: async (to, prefix) => {
      seen.push({ to, prefix });
    },
  });
  assert.equal(result.status, "updated");
  // Without this, `npm install -g` writes to the invoking user's default
  // prefix and the running copy is never replaced.
  assert.deepEqual(seen, [{ to: "0.6.0", prefix: "/usr/local" }]);
});