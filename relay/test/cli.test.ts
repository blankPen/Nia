// The npm bin's argument surface: defaults, overrides, and the service-unit
// renderers. Starting the server is covered by the protocol tests.

import assert from "node:assert/strict";
import { test } from "node:test";
import {
  DEFAULT_HOST,
  DEFAULT_PORT,
  UsageError,
  launchdPlist,
  parseArgs,
  systemdUnit,
} from "../src/cli.ts";

test("with no arguments the relay listens on every interface, the default port, and a data-dir DB", () => {
  const command = parseArgs([], {});
  assert.equal(command.kind, "serve");
  if (command.kind !== "serve") return;
  assert.equal(command.options.host, DEFAULT_HOST);
  assert.equal(command.options.port, DEFAULT_PORT);
  assert.match(command.options.database, /\.nia\/relay\.sqlite$/);
});

test("the environment names the same three things as the server always did", () => {
  const command = parseArgs([], {
    NIA_RELAY_HOST: "0.0.0.0",
    NIA_RELAY_PORT: "3000",
    NIA_RELAY_DB: "/srv/relay.sqlite",
  });
  assert.deepEqual(command, {
    kind: "serve",
    options: { host: "0.0.0.0", port: 3000, database: "/srv/relay.sqlite" },
  });
});

test("flags win over the environment; --data-dir names the DB", () => {
  const command = parseArgs(
    ["--host", "127.0.0.2", "--port", "0", "--data-dir", "/var/lib/nia"],
    { NIA_RELAY_HOST: "1.2.3.4", NIA_RELAY_PORT: "9" },
  );
  assert.equal(command.kind, "serve");
  if (command.kind !== "serve") return;
  assert.equal(command.options.host, "127.0.0.2");
  assert.equal(command.options.port, 0);
  assert.equal(command.options.database, "/var/lib/nia/relay.sqlite");

  const explicit = parseArgs(["--data-dir", "/var/lib/nia", "--db", "/srv/exact.sqlite"], {});
  assert.equal(
    explicit.kind === "serve" ? explicit.options.database : undefined,
    "/srv/exact.sqlite",
  );
});

test("bad input is a UsageError, not a stack trace", () => {
  assert.throws(() => parseArgs(["--port", "70000"], {}), UsageError);
  assert.throws(() => parseArgs(["--port", "nope"], {}), UsageError);
  assert.throws(() => parseArgs(["--wat"], {}), UsageError);
  assert.throws(() => parseArgs(["serve-all"], {}), UsageError);
});

test("help and version short-circuit before any socket work", () => {
  assert.equal(parseArgs(["--help"], {}).kind, "help");
  assert.equal(parseArgs(["help"], {}).kind, "help");
  assert.equal(parseArgs(["-V"], {}).kind, "version");
});

test("systemd-unit prints the service DEPLOY.md describes, with the data dir writable", () => {
  const command = parseArgs(["systemd-unit", "--data-dir", "/var/lib/nia", "--port", "27641"], {});
  assert.equal(command.kind, "systemd-unit");
  if (command.kind !== "systemd-unit") return;
  const unit = systemdUnit({ ...command, node: "/usr/bin/node", entry: "/opt/nia-relay/bin/nia-relay.ts" });
  assert.match(unit, /^\[Unit\]/);
  assert.match(unit, /User=nia/);
  assert.match(
    unit,
    /ExecStart="?\/usr\/bin\/node"? /,
  );
  assert.match(unit, /--db \/var\/lib\/nia\/relay\.sqlite/);
  assert.match(unit, /ReadWritePaths=\/var\/lib\/nia/);
  assert.match(unit, /WantedBy=multi-user\.target/);
});

test("launchd-plist quotes paths and keeps the agent alive", () => {
  const command = parseArgs(["launchd-plist"], {});
  assert.equal(command.kind, "launchd-plist");
  if (command.kind !== "launchd-plist") return;
  const plist = launchdPlist({
    ...command,
    node: "/Users/a/node",
    entry: "/Users/a/Library/packages/nia-relay/bin/nia-relay.ts",
    dataDir: "/Users/a/.nia",
  });
  assert.match(plist, /<string>sh\.nia\.relay<\/string>/);
  assert.match(plist, /<key>KeepAlive<\/key>/);
  assert.match(plist, /<string>\/Users\/a\/node<\/string>/);
  assert.match(plist, /<string>\/Users\/a\/\.nia\/relay\.log<\/string>/);
});

test("--auto-update and NIA_RELAY_AUTO_UPDATE flow into serve options", () => {
  const viaFlag = parseArgs(["--auto-update", "6h"], {});
  assert.equal(viaFlag.kind, "serve");
  if (viaFlag.kind !== "serve") return;
  assert.equal(viaFlag.options.autoUpdate, "6h");

  const viaEnv = parseArgs([], { NIA_RELAY_AUTO_UPDATE: "1d" });
  assert.equal(viaEnv.kind, "serve");
  if (viaEnv.kind !== "serve") return;
  assert.equal(viaEnv.options.autoUpdate, "1d");
});

test("a bogus --auto-update interval is a UsageError", () => {
  assert.throws(() => parseArgs(["--auto-update", "soon"], {}), UsageError);
});

test("self-update parses, and --check flips check-only", () => {
  const update = parseArgs(["self-update"], {});
  assert.deepEqual(update, { kind: "self-update", check: false, restart: true });

  const check = parseArgs(["self-update", "--check"], {});
  assert.deepEqual(check, { kind: "self-update", check: true, restart: true });
});

test("self-update restarts the installed service unless --no-restart says otherwise", () => {
  const manual = parseArgs(["self-update", "--no-restart"], {});
  assert.deepEqual(manual, { kind: "self-update", check: false, restart: false });
});

test("systemd-unit stays on-failure by default and switches to always for auto-update", () => {
  const plain = parseArgs(["systemd-unit", "--data-dir", "/var/lib/nia"], {});
  assert.equal(plain.kind, "systemd-unit");
  if (plain.kind !== "systemd-unit") return;
  const plainUnit = systemdUnit({ ...plain, node: "/usr/bin/node", entry: "/opt/x.js" });
  assert.match(plainUnit, /Restart=on-failure/);
  assert.doesNotMatch(plainUnit, /NIA_RELAY_AUTO_UPDATE/);

  const auto = parseArgs(["systemd-unit", "--data-dir", "/var/lib/nia", "--auto-update", "12h"], {});
  assert.equal(auto.kind, "systemd-unit");
  if (auto.kind !== "systemd-unit") return;
  const autoUnit = systemdUnit({ ...auto, node: "/usr/bin/node", entry: "/opt/x.js" });
  assert.match(autoUnit, /Restart=always/);
  assert.match(autoUnit, /Environment=NIA_RELAY_AUTO_UPDATE=12h/);
});

test("launchd-plist carries the auto-update interval in its environment", () => {
  const command = parseArgs(["launchd-plist", "--auto-update", "24h"], {});
  assert.equal(command.kind, "launchd-plist");
  if (command.kind !== "launchd-plist") return;
  const plist = launchdPlist({
    ...command,
    node: "/Users/a/node",
    entry: "/Users/a/x.js",
    dataDir: "/Users/a/.nia",
  });
  assert.match(plist, /<key>EnvironmentVariables<\/key>/);
  assert.match(plist, /<key>NIA_RELAY_AUTO_UPDATE<\/key>/);
  assert.match(plist, /<string>24h<\/string>/);
});
