// `nia-relay daemon …` — bind the relay to the machine's boot, plus the unit
// texts a deployment can install by hand.
//
// macOS gets a launchd LaunchAgent in `~/Library/LaunchAgents` (starts at
// login, relaunches after a crash — `KeepAlive`); Linux gets a systemd **user**
// unit in `~/.config/systemd/user` (starts with the user session;
// `loginctl enable-linger` makes it start at boot without one). Neither needs
// root: the relay is the user's own process, in the user's own home.
//
// The unit text lives here too (`systemd-unit`, `launchd-plist`), for
// deployments that manage their own service files (a root-owned system unit
// behind a reverse proxy, say).

import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { dirname, join } from "node:path";

/** Where a foreground `nia-relay` keeps its database, next to the app's data. */
export const DEFAULT_DATA_DIR = join(homedir(), ".nia");
/// The LaunchAgent's label (also the file name under `LaunchAgents`).
export const LAUNCHD_LABEL = "sh.nia.relay";
/// The systemd unit's name, in `systemd/user` (per user) or `systemd/system`.
export const SYSTEMD_UNIT_NAME = "nia-relay.service";

/** Environment variables handed to the service, as the operator set them. */
export interface ServiceEnv {
  [key: string]: string;
}

// ---------------------------------------------------------------------------
// Unit rendering (pure text)
// ---------------------------------------------------------------------------

export interface UnitInput {
  host: string;
  port: number;
  database: string;
  /** Auto-update interval (`6h`, `1d`); unset disables it. */
  autoUpdate?: string;
  /** Extra environment for the service (the pepper, the proxy flag, …). */
  env?: ServiceEnv;
  /** The Node binary to run. */
  node: string;
  /** The relay's entry script. */
  entry: string;
}

/** A launchd LaunchAgent: starts at login, relaunches after any exit. */
export function launchdPlist(input: UnitInput & { dataDir?: string }): string {
  const log = join(input.dataDir ?? DEFAULT_DATA_DIR, "relay.log");
  const argumentsXml = [
    input.node,
    input.entry,
    "--host",
    input.host,
    "--port",
    String(input.port),
    "--db",
    input.database,
  ]
    .map((argument) => `    <string>${xmlEscape(argument)}</string>`)
    .join("\n");
  // `RunAtLoad` + an unconditional `KeepAlive` already start on login and
  // relaunch after any exit (crash or update); the env keys the update timer.
  const variables: ServiceEnv = { ...(input.env ?? {}) };
  if (input.autoUpdate !== undefined) variables.NIA_RELAY_AUTO_UPDATE = input.autoUpdate;
  const envXml =
    Object.keys(variables).length === 0
      ? ""
      : `
  <key>EnvironmentVariables</key>
  <dict>
${Object.entries(variables)
  .map(([key, value]) => `    <key>${xmlEscape(key)}</key>\n    <string>${xmlEscape(value)}</string>`)
  .join("\n")}
  </dict>`;
  return `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>${LAUNCHD_LABEL}</string>
  <key>ProgramArguments</key>
  <array>
${argumentsXml}
  </array>${envXml}
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
  <key>StandardOutPath</key>
  <string>${xmlEscape(log)}</string>
  <key>StandardErrorPath</key>
  <string>${xmlEscape(log)}</string>
</dict>
</plist>
`;
}

/**
 * A systemd **system** unit (root-owned, `/etc/systemd/system`): the
 * production layout `DEPLOY.md` describes, with a dedicated service user.
 */
export function systemdUnit(
  input: UnitInput & { user: string; dataDir: string },
): string {
  const exec = [
    input.node,
    input.entry,
    "--host",
    input.host,
    "--port",
    String(input.port),
    "--db",
    input.database,
  ]
    .map(systemdQuote)
    .join(" ");
  // Auto-update upgrades then exits cleanly to load the new code, which a
  // `Restart=on-failure` unit would not pick up — a clean exit is not a
  // failure. `Restart=always` keeps the daemon up across both crash and
  // update; a manual `systemctl stop` still stops it.
  const restart = input.autoUpdate !== undefined ? "always" : "on-failure";
  const autoUpdateEnv =
    input.autoUpdate !== undefined
      ? `Environment=NIA_RELAY_AUTO_UPDATE=${systemdQuote(input.autoUpdate)}\n`
      : "";
  return `[Unit]
Description=Nia relay
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User=${input.user}
Group=${input.user}
WorkingDirectory=${input.dataDir}
ExecStart=${exec}
${autoUpdateEnv}Restart=${restart}
RestartSec=3
NoNewPrivileges=true
ProtectSystem=strict
ProtectHome=true
PrivateTmp=true
ReadWritePaths=${systemdQuote(input.dataDir)}

[Install]
WantedBy=multi-user.target
`;
}

/**
 * A systemd **user** unit (`~/.config/systemd/user`): what `daemon install`
 * writes. No `User=` (a user unit already runs as its owner), no
 * `ProtectHome` (the database lives in the home directory), and
 * `WantedBy=default.target` — the user session's target.
 */
export function systemdUserUnit(input: UnitInput): string {
  const exec = [
    input.node,
    input.entry,
    "--host",
    input.host,
    "--port",
    String(input.port),
    "--db",
    input.database,
  ]
    .map(systemdQuote)
    .join(" ");
  const restart = input.autoUpdate !== undefined ? "always" : "on-failure";
  const env = serviceEnvLines(input.env, input.autoUpdate);
  return `[Unit]
Description=Nia relay
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
ExecStart=${exec}
${env}Restart=${restart}
RestartSec=3

[Install]
WantedBy=default.target
`;
}

// ---------------------------------------------------------------------------
// Paths
// ---------------------------------------------------------------------------

/** `~/Library/LaunchAgents/sh.nia.relay.plist`. */
export function launchdPlistPath(home: string): string {
  return join(home, "Library", "LaunchAgents", `${LAUNCHD_LABEL}.plist`);
}

/** `~/.config/systemd/user/nia-relay.service` (or `$XDG_CONFIG_HOME`). */
export function systemdUnitPath(home: string, xdgConfigHome?: string): string {
  const config = xdgConfigHome ?? join(home, ".config");
  return join(config, "systemd", "user", SYSTEMD_UNIT_NAME);
}

// ---------------------------------------------------------------------------
// The daemon commands
// ---------------------------------------------------------------------------

export type DaemonAction =
  | "install"
  | "uninstall"
  | "start"
  | "stop"
  | "restart"
  | "status";

export const DAEMON_ACTIONS: readonly DaemonAction[] = [
  "install",
  "uninstall",
  "start",
  "stop",
  "restart",
  "status",
];

export interface DaemonOptions {
  host: string;
  port: number;
  database: string;
  dataDir: string;
  autoUpdate?: string;
  /** Environment for the service: the operator's own `NIA_RELAY_*` values. */
  env: ServiceEnv;
  /** `$XDG_CONFIG_HOME`, for the systemd unit's path. */
  xdgConfigHome?: string;
}

export interface CommandOutcome {
  status: number;
  stdout: string;
  stderr: string;
}

/**
 * The machine the commands act on. Everything that touches the system goes
 * through this, so the commands can be tested without a service manager.
 */
export interface DaemonHost {
  platform: NodeJS.Platform;
  home: string;
  /** The user's uid — the launchd `gui/<uid>` domain. */
  uid: number;
  node: string;
  entry: string;
  run(program: string, args: string[]): CommandOutcome;
  writeFile(path: string, contents: string): void;
  readFile(path: string): string | undefined;
  makeDir(path: string): void;
  removeFile(path: string): boolean;
  fileExists(path: string): boolean;
}

/** The real machine: `launchctl` / `systemctl`, and this user's home. */
export function realDaemonHost(input: {
  node: string;
  entry: string;
  platform?: NodeJS.Platform;
  home?: string;
  uid?: number;
}): DaemonHost {
  const platform = input.platform ?? process.platform;
  const home = input.home ?? homedir();
  const uid = input.uid ?? process.getuid?.() ?? 0;
  return {
    platform,
    home,
    uid,
    node: input.node,
    entry: input.entry,
    run: (program, args) => {
      const result = spawnSync(program, args, { encoding: "utf8" });
      return {
        status: result.status ?? 1,
        stdout: result.stdout ?? "",
        stderr: result.stderr ?? "",
      };
    },
    writeFile: (path, contents) => {
      writeFileSync(path, contents, { mode: 0o644 });
    },
    readFile: (path) => {
      try {
        return readFileSync(path, "utf8");
      } catch {
        return undefined;
      }
    },
    makeDir: (path) => {
      mkdirSync(path, { recursive: true });
    },
    removeFile: (path) => {
      if (!existsSync(path)) return false;
      rmSync(path, { force: true });
      return true;
    },
    fileExists: (path) => existsSync(path),
  };
}

/**
 * Run one daemon action. Returns the lines to print (the caller prints
 * them); a failed service-manager call throws.
 */
export function runDaemon(
  action: DaemonAction,
  options: DaemonOptions,
  host: DaemonHost,
): string[] {
  if (host.platform === "darwin") {
    switch (action) {
      case "install":
        return installLaunchd(options, host);
      case "uninstall":
        return uninstallLaunchd(options, host);
      case "start":
        return startLaunchd(options, host);
      case "stop":
        return stopLaunchd(options, host);
      case "restart":
        return restartLaunchd(options, host);
      case "status":
        return statusLaunchd(options, host);
    }
  }
  if (host.platform === "linux") {
    switch (action) {
      case "install":
        return installSystemd(options, host);
      case "uninstall":
        return uninstallSystemd(options, host);
      case "start":
        return startSystemd(options, host);
      case "stop":
        return stopSystemd(options, host);
      case "restart":
        return restartSystemd(options, host);
      case "status":
        return statusSystemd(options, host);
    }
  }
  throw new Error(
    `nia-relay daemon is only supported on macOS (launchd) and Linux (systemd); this is ${host.platform}`,
  );
}

// ---------------------------------------------------------------------------
// macOS (launchd)
// ---------------------------------------------------------------------------

function launchdDomain(host: DaemonHost): string {
  return `gui/${host.uid}`;
}

function launchdTarget(host: DaemonHost): string {
  return `${launchdDomain(host)}/${LAUNCHD_LABEL}`;
}

function installLaunchd(options: DaemonOptions, host: DaemonHost): string[] {
  const plist = launchdPlistPath(host.home);
  host.makeDir(dirname(plist));
  host.makeDir(options.dataDir);
  // Enable first: a label that was disabled once refuses `bootstrap` until it
  // is enabled again, and the override database does not need the job loaded.
  host.run("launchctl", ["enable", launchdTarget(host)]);
  // Reinstall-friendly: unload any previous incarnation before rewriting.
  host.run("launchctl", ["bootout", launchdTarget(host)]);
  host.writeFile(
    plist,
    launchdPlist({
      host: options.host,
      port: options.port,
      database: options.database,
      dataDir: options.dataDir,
      node: host.node,
      entry: host.entry,
      env: options.env,
      ...(options.autoUpdate !== undefined ? { autoUpdate: options.autoUpdate } : {}),
    }),
  );
  mustRun(host, "launchctl", ["bootstrap", launchdDomain(host), plist]);
  const lines = [
    `Installed and started ${LAUNCHD_LABEL} (${plist}).`,
    `It starts at login and relaunches itself after a crash.`,
    `Logs: ${join(options.dataDir, "relay.log")}`,
  ];
  const hint = versionManagerHint(host.node);
  if (hint !== undefined) lines.push(hint);
  return lines;
}

function uninstallLaunchd(_options: DaemonOptions, host: DaemonHost): string[] {
  host.run("launchctl", ["bootout", launchdTarget(host)]);
  const plist = launchdPlistPath(host.home);
  if (!host.removeFile(plist)) return ["Not installed."];
  return [`Removed ${plist}.`];
}

function startLaunchd(options: DaemonOptions, host: DaemonHost): string[] {
  requireInstalled(host, launchdPlistPath(host.home));
  mustRun(host, "launchctl", ["kickstart", launchdTarget(host)]);
  return ["Started."];
}

function stopLaunchd(_options: DaemonOptions, host: DaemonHost): string[] {
  mustRun(host, "launchctl", ["bootout", launchdTarget(host)]);
  return ["Stopped."];
}

function restartLaunchd(options: DaemonOptions, host: DaemonHost): string[] {
  requireInstalled(host, launchdPlistPath(host.home));
  mustRun(host, "launchctl", ["kickstart", "-k", launchdTarget(host)]);
  return ["Restarted."];
}

function statusLaunchd(_options: DaemonOptions, host: DaemonHost): string[] {
  const outcome = host.run("launchctl", ["print", launchdTarget(host)]);
  if (outcome.status !== 0) {
    const installed = host.fileExists(launchdPlistPath(host.home));
    return [
      `${LAUNCHD_LABEL}: not loaded${
        installed
          ? " (installed — `nia-relay daemon start`)"
          : " (not installed — `nia-relay daemon install`)"
      }`,
    ];
  }
  // `launchctl print` is pages long; surface just the liveness lines.
  const lines = [`${LAUNCHD_LABEL}: loaded`];
  for (const line of outcome.stdout.split("\n")) {
    const trimmed = line.trim();
    if (
      trimmed.startsWith("state = ") ||
      trimmed.startsWith("pid = ") ||
      trimmed.startsWith("last exit code = ")
    ) {
      lines.push(`  ${trimmed}`);
    }
  }
  // The log path is the installed agent's, not this command's default: the
  // service may have been installed with another --data-dir.
  const log = installedLogPath(host);
  if (log !== undefined) lines.push(`Logs: ${log}`);
  return lines;
}

/** The `StandardOutPath` of the installed LaunchAgent, if it is readable. */
function installedLogPath(host: DaemonHost): string | undefined {
  const plist = host.readFile(launchdPlistPath(host.home));
  if (plist === undefined) return undefined;
  const match = /<key>StandardOutPath<\/key>\s*<string>([\s\S]*?)<\/string>/.exec(plist);
  if (match === null) return undefined;
  return match[1]!
    .replaceAll("&amp;", "&")
    .replaceAll("&lt;", "<")
    .replaceAll("&gt;", ">")
    .replaceAll("&quot;", '"')
    .replaceAll("&apos;", "'");
}

/**
 * A Node that lives in a version manager's directory moves when the manager
 * installs a new version — the service would then point at a binary that is
 * gone. Say so at install time rather than at the next login.
 */
function versionManagerHint(node: string): string | undefined {
  if (
    /\/node-versions\//.test(node) ||
    /\.nvm\/versions\//.test(node) ||
    /\.asdf\/installs\/nodejs\//.test(node)
  ) {
    return "Node lives in a version manager's directory — after upgrading Node, run `nia-relay daemon install` again so the service points at the new binary.";
  }
  return undefined;
}

// ---------------------------------------------------------------------------
// Linux (systemd --user)
// ---------------------------------------------------------------------------

function installSystemd(options: DaemonOptions, host: DaemonHost): string[] {
  const unit = systemdUnitPath(host.home, options.xdgConfigHome);
  host.makeDir(dirname(unit));
  host.makeDir(options.dataDir);
  host.writeFile(
    unit,
    systemdUserUnit({
      host: options.host,
      port: options.port,
      database: options.database,
      node: host.node,
      entry: host.entry,
      env: options.env,
      ...(options.autoUpdate !== undefined ? { autoUpdate: options.autoUpdate } : {}),
    }),
  );
  mustRun(host, "systemctl", ["--user", "daemon-reload"]);
  mustRun(host, "systemctl", ["--user", "enable", "--now", SYSTEMD_UNIT_NAME]);
  const lines = [
    `Installed and started ${SYSTEMD_UNIT_NAME} (${unit}).`,
    `It starts with your user session and relaunches itself after a crash.`,
    `For start-at-boot without an active login session (VPS): loginctl enable-linger $USER`,
    `Logs: journalctl --user -u ${SYSTEMD_UNIT_NAME}`,
  ];
  const hint = versionManagerHint(host.node);
  if (hint !== undefined) lines.push(hint);
  return lines;
}

function uninstallSystemd(options: DaemonOptions, host: DaemonHost): string[] {
  host.run("systemctl", ["--user", "disable", "--now", SYSTEMD_UNIT_NAME]);
  const unit = systemdUnitPath(host.home, options.xdgConfigHome);
  if (!host.removeFile(unit)) return ["Not installed."];
  host.run("systemctl", ["--user", "daemon-reload"]);
  return [`Removed ${unit}.`];
}

function startSystemd(_options: DaemonOptions, host: DaemonHost): string[] {
  mustRun(host, "systemctl", ["--user", "start", SYSTEMD_UNIT_NAME]);
  return ["Started."];
}

function stopSystemd(_options: DaemonOptions, host: DaemonHost): string[] {
  mustRun(host, "systemctl", ["--user", "stop", SYSTEMD_UNIT_NAME]);
  return ["Stopped."];
}

function restartSystemd(_options: DaemonOptions, host: DaemonHost): string[] {
  mustRun(host, "systemctl", ["--user", "restart", SYSTEMD_UNIT_NAME]);
  return ["Restarted."];
}

function statusSystemd(_options: DaemonOptions, host: DaemonHost): string[] {
  const outcome = host.run("systemctl", [
    "--user",
    "--no-pager",
    "status",
    SYSTEMD_UNIT_NAME,
  ]);
  const lines = outcome.stdout
    .split("\n")
    .map((line) => line.trimEnd())
    .filter((line) => line.length > 0);
  if (outcome.status !== 0 && lines.length === 0) {
    return [`${SYSTEMD_UNIT_NAME}: not installed — \`nia-relay daemon install\``];
  }
  return lines;
}

// ---------------------------------------------------------------------------
// Restarting an installed service
// ---------------------------------------------------------------------------

/**
 * Restart the service that is already installed, so a freshly installed
 * version is the one that runs. Returns `undefined` when no service file is
 * installed — nothing to restart, and the caller says so.
 *
 * The unit the relay is registered as decides which manager is asked: a
 * launchd agent in `~/Library/LaunchAgents`, a systemd **user** unit in
 * `~/.config/systemd/user`, or a root-owned systemd **system** unit in
 * `/etc/systemd/system` (the layout `DEPLOY.md` describes for a VPS).
 */
export function restartInstalledService(host: DaemonHost): string[] | undefined {
  if (host.platform === "darwin") {
    if (!host.fileExists(launchdPlistPath(host.home))) return undefined;
    mustRun(host, "launchctl", ["kickstart", "-k", launchdTarget(host)]);
    return [`Restarted ${LAUNCHD_LABEL}.`];
  }
  if (host.platform === "linux") {
    if (host.fileExists(systemdUnitPath(host.home))) {
      mustRun(host, "systemctl", ["--user", "restart", SYSTEMD_UNIT_NAME]);
      return [`Restarted ${SYSTEMD_UNIT_NAME}.`];
    }
    if (host.fileExists(join("/etc", "systemd", "system", SYSTEMD_UNIT_NAME))) {
      mustRun(host, "systemctl", ["restart", SYSTEMD_UNIT_NAME]);
      return [`Restarted ${SYSTEMD_UNIT_NAME}.`];
    }
    return undefined;
  }
  return undefined;
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

function requireInstalled(host: DaemonHost, path: string): void {
  if (!host.fileExists(path)) {
    throw new Error(`not installed — run \`nia-relay daemon install\` first`);
  }
}

/** Run a command and fail loudly when the service manager says no. */
function mustRun(host: DaemonHost, program: string, args: string[]): void {
  const outcome = host.run(program, args);
  if (outcome.status !== 0) {
    const detail = outcome.stderr.trim() || outcome.stdout.trim();
    throw new Error(
      `${program} ${args.join(" ")} failed (${outcome.status})${
        detail ? `: ${detail}` : ""
      }`,
    );
  }
}

/** The `Environment=` lines of a systemd unit, one per variable. */
function serviceEnvLines(env: ServiceEnv | undefined, autoUpdate?: string): string {
  const variables: ServiceEnv = { ...(env ?? {}) };
  if (autoUpdate !== undefined) variables.NIA_RELAY_AUTO_UPDATE = autoUpdate;
  return Object.entries(variables)
    .map(([key, value]) => `${systemdEnvLine(key, value)}\n`)
    .join("");
}

/** `Environment=KEY=value`, quoted only when the value needs it. */
function systemdEnvLine(key: string, value: string): string {
  if (/^[A-Za-z0-9_./:@+-]*$/.test(value)) return `Environment=${key}=${value}`;
  const escaped = value.replaceAll("\\", "\\\\").replaceAll('"', '\\"');
  return `Environment="${key}=${escaped}"`;
}

function systemdQuote(value: string): string {
  return /[\s"\\]/.test(value)
    ? `"${value.replaceAll("\\", "\\\\").replaceAll('"', '\\"')}"`
    : value;
}

function xmlEscape(value: string): string {
  return value
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;")
    .replaceAll("'", "&apos;");
}
