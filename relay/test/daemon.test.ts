// `nia-relay daemon` — the boot service. The service manager is faked here:
// every command and every file the commands touch goes through `DaemonHost`,
// so the tests never touch launchd or systemd.

import assert from "node:assert/strict";
import { test } from "node:test";
import { UsageError, parseArgs } from "../src/cli.ts";
import {
  LAUNCHD_LABEL,
  launchdPlistPath,
  restartInstalledService,
  runDaemon,
  systemdUnitPath,
  systemdUserUnit,
  type CommandOutcome,
  type DaemonHost,
  type DaemonOptions,
} from "../src/daemon.ts";

interface FakeHost extends DaemonHost {
  calls: string[];
  files: Map<string, string>;
}

function fakeHost(input: {
  platform: NodeJS.Platform;
  home: string;
  uid?: number;
  run?: (program: string, args: string[]) => CommandOutcome;
}): FakeHost {
  const calls: string[] = [];
  const files = new Map<string, string>();
  const host: DaemonHost = {
    platform: input.platform,
    home: input.home,
    uid: input.uid ?? 501,
    node: "/usr/local/bin/node",
    entry: "/usr/local/lib/node_modules/nia-relay/dist/bin/nia-relay.js",
    run: (program, args) => {
      calls.push([program, ...args].join(" "));
      return input.run?.(program, args) ?? { status: 0, stdout: "", stderr: "" };
    },
    writeFile: (path, contents) => {
      files.set(path, contents);
    },
    readFile: (path) => files.get(path),
    makeDir: (path) => {
      calls.push(`mkdir ${path}`);
    },
    removeFile: (path) => files.delete(path),
    fileExists: (path) => files.has(path),
  };
  return Object.assign(host, { calls, files });
}

function options(overrides: Partial<DaemonOptions> = {}): DaemonOptions {
  return {
    host: "0.0.0.0",
    port: 27641,
    database: "/Users/a/.nia/relay.sqlite",
    dataDir: "/Users/a/.nia",
    env: {},
    ...overrides,
  };
}

// ---------------------------------------------------------------------------
// Parsing
// ---------------------------------------------------------------------------

test("`daemon` alone installs; an action word selects the operation", () => {
  const bare = parseArgs(["daemon"], {});
  assert.equal(bare.kind, "daemon");
  if (bare.kind !== "daemon") return;
  assert.equal(bare.action, "install");
  assert.equal(bare.options.host, "0.0.0.0");
  assert.equal(bare.options.port, 27641);
  assert.match(bare.options.database, /\.nia\/relay\.sqlite$/);
  assert.equal(bare.options.dataDir, bare.options.database.replace(/\/relay\.sqlite$/, ""));

  for (const action of ["install", "uninstall", "start", "stop", "restart", "status"]) {
    const parsed = parseArgs(["daemon", action], {});
    assert.equal(parsed.kind, "daemon");
    if (parsed.kind !== "daemon") continue;
    assert.equal(parsed.action, action);
  }
});

test("daemon takes the same host/port/db flags the relay does", () => {
  const parsed = parseArgs(
    ["daemon", "install", "--host", "0.0.0.0", "--port", "3000", "--db", "/srv/r.sqlite"],
    {},
  );
  assert.equal(parsed.kind, "daemon");
  if (parsed.kind !== "daemon") return;
  assert.equal(parsed.options.host, "0.0.0.0");
  assert.equal(parsed.options.port, 3000);
  assert.equal(parsed.options.database, "/srv/r.sqlite");
});

test("an unknown daemon action is a UsageError", () => {
  assert.throws(() => parseArgs(["daemon", "instal"], {}), UsageError);
  assert.throws(() => parseArgs(["daemon", "boot"], {}), UsageError);
});

test("the operator's own NIA_RELAY_* variables ride along into the service", () => {
  const parsed = parseArgs(["daemon"], {
    NIA_RELAY_PEPPER: "a".repeat(64),
    NIA_RELAY_TRUST_PROXY: "1",
    NIA_RELAY_HOST: "0.0.0.0",
  });
  assert.equal(parsed.kind, "daemon");
  if (parsed.kind !== "daemon") return;
  assert.equal(parsed.options.env.NIA_RELAY_PEPPER, "a".repeat(64));
  assert.equal(parsed.options.env.NIA_RELAY_TRUST_PROXY, "1");
  // The host is an argument in the unit, not an environment variable.
  assert.equal(parsed.options.env.NIA_RELAY_HOST, undefined);
  assert.equal(parsed.options.host, "0.0.0.0");
});

// ---------------------------------------------------------------------------
// macOS
// ---------------------------------------------------------------------------

test("install on macOS writes the LaunchAgent and hands it to launchctl", () => {
  const host = fakeHost({ platform: "darwin", home: "/Users/a" });
  const lines = runDaemon("install", options(), host);

  const plist = launchdPlistPath("/Users/a");
  assert.equal(plist, "/Users/a/Library/LaunchAgents/sh.nia.relay.plist");
  const written = host.files.get(plist);
  assert.ok(written, "the LaunchAgent is written");
  assert.match(written, /<string>sh\.nia\.relay<\/string>/);
  assert.match(written, /<string>--port<\/string>\s*<string>27641<\/string>/);
  assert.match(written, /<string>\/Users\/a\/\.nia\/relay\.sqlite<\/string>/);
  assert.match(written, /<key>KeepAlive<\/key>/);

  assert.ok(
    host.calls.includes(`launchctl bootstrap gui/501 ${plist}`),
    `launchctl bootstrap is called: ${host.calls.join(" | ")}`,
  );
  assert.ok(host.calls.includes(`launchctl enable gui/501/${LAUNCHD_LABEL}`));
  // The old incarnation is unloaded before the file is rewritten.
  assert.ok(
    host.calls.indexOf(`launchctl bootout gui/501/${LAUNCHD_LABEL}`) <
      host.calls.indexOf(`launchctl bootstrap gui/501 ${plist}`),
  );
  assert.ok(lines.join("\n").includes("Installed and started"));
});

test("install on macOS carries the pepper into the agent's environment", () => {
  const host = fakeHost({ platform: "darwin", home: "/Users/a" });
  runDaemon("install", options({ env: { NIA_RELAY_PEPPER: "beef" } }), host);
  const written = host.files.get(launchdPlistPath("/Users/a")) ?? "";
  assert.match(written, /<key>NIA_RELAY_PEPPER<\/key>/);
  assert.match(written, /<string>beef<\/string>/);
});

test("uninstall on macOS boots the agent out and removes its file", () => {
  const host = fakeHost({ platform: "darwin", home: "/Users/a" });
  runDaemon("install", options(), host);
  const lines = runDaemon("uninstall", options(), host);
  assert.ok(host.calls.includes(`launchctl bootout gui/501/${LAUNCHD_LABEL}`));
  assert.equal(host.files.has(launchdPlistPath("/Users/a")), false);
  assert.match(lines.join("\n"), /Removed/);
});

test("uninstall on macOS says so when nothing is installed", () => {
  const host = fakeHost({ platform: "darwin", home: "/Users/a" });
  const lines = runDaemon("uninstall", options(), host);
  assert.match(lines.join("\n"), /Not installed/);
});

test("start without an installed agent is an error, not a silent no-op", () => {
  const host = fakeHost({ platform: "darwin", home: "/Users/a" });
  assert.throws(() => runDaemon("start", options(), host), /not installed/);
});

test("status on macOS reports the agent's liveness", () => {
  const host = fakeHost({
    platform: "darwin",
    home: "/Users/a",
    run: () => ({
      status: 0,
      stdout: "state = running\npid = 4242\nlast exit code = 1\n",
      stderr: "",
    }),
  });
  const lines = runDaemon("status", options(), host).join("\n");
  assert.match(lines, /sh\.nia\.relay: loaded/);
  assert.match(lines, /state = running/);
  assert.match(lines, /pid = 4242/);
});

test("status on macOS says when the agent is not loaded", () => {
  const host = fakeHost({
    platform: "darwin",
    home: "/Users/a",
    run: () => ({ status: 113, stdout: "", stderr: "Could not find service" }),
  });
  const lines = runDaemon("status", options(), host).join("\n");
  assert.match(lines, /not loaded/);
  assert.match(lines, /nia-relay daemon install/);
});

test("status reports the log file of the installed agent, not this command's default", () => {
  const host = fakeHost({
    platform: "darwin",
    home: "/Users/a",
    run: () => ({ status: 0, stdout: "state = running\n", stderr: "" }),
  });
  // Installed with another data directory than the one status was asked with.
  runDaemon("install", options({ dataDir: "/srv/nia" }), host);
  const lines = runDaemon("status", options(), host).join("\n");
  assert.match(lines, /Logs: \/srv\/nia\/relay\.log/);
});

test("install says so when Node lives in a version manager's directory", () => {
  const host = fakeHost({ platform: "darwin", home: "/Users/a" });
  host.node = "/Users/a/.local/share/fnm/node-versions/v22.22.2/installation/bin/node";
  const lines = runDaemon("install", options(), host).join("\n");
  assert.match(lines, /version manager/);
  assert.match(lines, /nia-relay daemon install/);
});

// ---------------------------------------------------------------------------
// Linux
// ---------------------------------------------------------------------------

test("install on Linux writes a systemd user unit and enables it", () => {
  const host = fakeHost({ platform: "linux", home: "/home/a" });
  const lines = runDaemon("install", options(), host);

  const unit = systemdUnitPath("/home/a");
  assert.equal(unit, "/home/a/.config/systemd/user/nia-relay.service");
  const written = host.files.get(unit);
  assert.ok(written, "the unit is written");
  // A user unit runs as its owner: no User=, and no ProtectHome (the database
  // lives in the home directory).
  assert.doesNotMatch(written, /^User=/m);
  assert.doesNotMatch(written, /ProtectHome/);
  assert.match(written, /WantedBy=default\.target/);
  assert.match(written, /--port 27641/);

  assert.ok(host.calls.includes("systemctl --user daemon-reload"));
  assert.ok(host.calls.includes("systemctl --user enable --now nia-relay.service"));
  assert.ok(lines.join("\n").includes("loginctl enable-linger"));
});

test("install on Linux honours XDG_CONFIG_HOME", () => {
  const host = fakeHost({ platform: "linux", home: "/home/a" });
  runDaemon("install", options({ xdgConfigHome: "/home/a/.cfg" }), host);
  assert.ok(host.files.has("/home/a/.cfg/systemd/user/nia-relay.service"));
});

test("uninstall on Linux disables the unit and removes it", () => {
  const host = fakeHost({ platform: "linux", home: "/home/a" });
  runDaemon("install", options(), host);
  const lines = runDaemon("uninstall", options(), host);
  assert.ok(host.calls.includes("systemctl --user disable --now nia-relay.service"));
  assert.equal(host.files.has(systemdUnitPath("/home/a")), false);
  assert.match(lines.join("\n"), /Removed/);
});

test("the user unit carries the auto-update interval and the pepper", () => {
  const unit = systemdUserUnit({
    host: "0.0.0.0",
    port: 27641,
    database: "/home/a/.nia/relay.sqlite",
    autoUpdate: "12h",
    env: { NIA_RELAY_PEPPER: "beef" },
    node: "/usr/bin/node",
    entry: "/opt/nia-relay.js",
  });
  assert.match(unit, /Environment=NIA_RELAY_AUTO_UPDATE=12h/);
  assert.match(unit, /Environment=NIA_RELAY_PEPPER=beef/);
  // With auto-update on, the updater's exit must relaunch the unit — it
  // exits non-zero, so both `always` and `on-failure` pick it up.
  assert.match(unit, /Restart=always/);
  assert.match(unit, /ExecStart=\/usr\/bin\/node \/opt\/nia-relay\.js --host 0\.0\.0\.0/);
});

// ---------------------------------------------------------------------------
// Restarting an installed service
// ---------------------------------------------------------------------------

test("restarting after an update kicks the installed launchd agent", () => {
  const host = fakeHost({ platform: "darwin", home: "/Users/a" });
  runDaemon("install", options(), host);
  host.calls.length = 0;
  const lines = restartInstalledService(host);
  assert.ok(lines);
  assert.match(lines.join("\n"), /Restarted/);
  assert.ok(host.calls.includes("launchctl kickstart -k gui/501/sh.nia.relay"));
});

test("restarting after an update restarts the systemd user unit", () => {
  const host = fakeHost({ platform: "linux", home: "/home/a" });
  runDaemon("install", options(), host);
  host.calls.length = 0;
  const lines = restartInstalledService(host);
  assert.ok(lines);
  assert.match(lines.join("\n"), /Restarted/);
  assert.ok(host.calls.includes("systemctl --user restart nia-relay.service"));
});

test("nothing installed means nothing to restart", () => {
  const host = fakeHost({ platform: "darwin", home: "/Users/a" });
  assert.equal(restartInstalledService(host), undefined);

  const linux = fakeHost({ platform: "linux", home: "/home/a" });
  assert.equal(restartInstalledService(linux), undefined);
});

// ---------------------------------------------------------------------------
// Elsewhere
// ---------------------------------------------------------------------------

test("a platform without a service manager says so", () => {
  const host = fakeHost({ platform: "win32", home: "C:\\Users\\a" });
  assert.throws(() => runDaemon("install", options(), host), /macOS.*Linux/);
});
