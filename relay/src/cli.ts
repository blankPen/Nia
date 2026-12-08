// The `nia-relay` command: run the relay, or print a service unit for it.
//
// The package is zero-dependency and ships the TypeScript sources; Node ≥ 22.18
// runs them natively (`node:sqlite`, type stripping). Everything here is a thin
// shell over `server.ts` so `node src/server.ts` keeps working unchanged.

import { realpathSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";
import { parseInterval, updateToLatest } from "./updater.ts";
import { packageVersion } from "./version.ts";

export const DEFAULT_HOST = "127.0.0.1";
export const DEFAULT_PORT = 28641;
/// Where a foreground `nia-relay` keeps its database, next to the app's data.
export const DEFAULT_DATA_DIR = join(homedir(), ".nia");
/// The systemd unit's data directory (`DEPLOY.md`'s production layout).
export const SYSTEMD_DATA_DIR = "/var/lib/nia";

export interface ServeOptions {
  host: string;
  port: number;
  database: string;
  /** Auto-update interval (`30s`, `6h`, `1d`, …); unset disables it. */
  autoUpdate?: string;
}

export type Command =
  | { kind: "serve"; options: ServeOptions }
  | ({ kind: "systemd-unit"; user: string; dataDir: string } & ServeOptions)
  | ({ kind: "launchd-plist" } & ServeOptions)
  | { kind: "self-update"; check: boolean }
  | { kind: "help" }
  | { kind: "version" };

export class UsageError extends Error {}

/** `~/.nia/relay.sqlite`, the CLI's default (absolute: never the CWD). */
export function defaultDatabase(dataDir = DEFAULT_DATA_DIR): string {
  return join(dataDir, "relay.sqlite");
}

/** The version in the package this file belongs to (source or compiled). */
export { packageVersion };

/**
 * Parse the command line. `env` is a parameter so tests never touch the real
 * environment; it follows the relay's existing variables.
 */
export function parseArgs(
  argv: readonly string[],
  env: NodeJS.ProcessEnv = process.env,
): Command {
  const args = [...argv];
  let command: Command["kind"] = "serve";
  const first = args[0];
  if (first !== undefined && !first.startsWith("-")) {
    args.shift();
    if (first === "systemd-unit" || first === "launchd-plist" || first === "self-update") {
      command = first;
    } else if (first === "help") {
      return { kind: "help" };
    } else {
      throw new UsageError(`unknown command: ${first}`);
    }
  }

  let host = env.NIA_RELAY_HOST ?? DEFAULT_HOST;
  let rawPort = env.NIA_RELAY_PORT ?? String(DEFAULT_PORT);
  let database = env.NIA_RELAY_DB;
  let dataDir: string | undefined;
  let user = env.NIA_RELAY_USER ?? "nia";
  let autoUpdate = env.NIA_RELAY_AUTO_UPDATE?.trim() || undefined;
  let check = false;

  const value = (flag: string, at: number): string => {
    const next = args[at + 1];
    if (next === undefined) throw new UsageError(`${flag} needs a value`);
    return next;
  };

  for (let i = 0; i < args.length; i += 1) {
    const arg = args[i]!;
    switch (arg) {
      case "--host":
        host = value(arg, i);
        i += 1;
        break;
      case "--port":
        rawPort = value(arg, i);
        i += 1;
        break;
      case "--db":
        database = value(arg, i);
        i += 1;
        break;
      case "--data-dir":
        dataDir = value(arg, i);
        i += 1;
        break;
      case "--user":
        user = value(arg, i);
        i += 1;
        break;
      case "--auto-update":
        autoUpdate = value(arg, i);
        i += 1;
        break;
      case "--check":
        check = true;
        break;
      case "--help":
      case "-h":
        return { kind: "help" };
      case "--version":
      case "-V":
        return { kind: "version" };
      default:
        throw new UsageError(`unknown option: ${arg}`);
    }
  }

  const port = Number(rawPort);
  if (!Number.isInteger(port) || port < 0 || port > 65535) {
    throw new UsageError(`invalid port: ${rawPort}`);
  }

  if (autoUpdate !== undefined && parseInterval(autoUpdate) === null) {
    throw new UsageError(`invalid auto-update interval: ${autoUpdate}`);
  }
  if (command === "self-update") {
    return { kind: "self-update", check };
  }

  const directory =
    dataDir ??
    (command === "systemd-unit" ? SYSTEMD_DATA_DIR : DEFAULT_DATA_DIR);
  // `--data-dir` names the whole layout; `--db` and NIA_RELAY_DB are exact.
  const resolved = database ?? defaultDatabase(directory);
  const options: ServeOptions = {
    host,
    port,
    database: resolved,
    ...(autoUpdate !== undefined ? { autoUpdate } : {}),
  };
  if (command === "systemd-unit") {
    return { kind: "systemd-unit", user, dataDir: directory, ...options };
  }
  if (command === "launchd-plist") {
    return { kind: "launchd-plist", ...options };
  }
  return { kind: "serve", options };
}

/**
 * The entry script that is running (the TypeScript bin in a checkout, the
 * compiled one in an npm install). `realpath` resolves the npm bin symlink.
 */
export function entryScript(): string {
  const invoked = process.argv[1];
  if (invoked === undefined) {
    throw new Error("cannot locate the nia-relay entry script");
  }
  return realpathSync(invoked);
}

export function systemdUnit(input: {
  user: string;
  dataDir: string;
  host: string;
  port: number;
  database: string;
  autoUpdate?: string;
  node?: string;
  entry?: string;
}): string {
  const node = input.node ?? process.execPath;
  const entry = input.entry ?? entryScript();
  const exec = [node, entry, "--host", input.host, "--port", String(input.port), "--db", input.database]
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

export function launchdPlist(input: {
  host: string;
  port: number;
  database: string;
  autoUpdate?: string;
  node?: string;
  entry?: string;
  dataDir?: string;
}): string {
  const node = input.node ?? process.execPath;
  const entry = input.entry ?? entryScript();
  const log = join(input.dataDir ?? DEFAULT_DATA_DIR, "relay.log");
  const argumentsXml = [node, entry, "--host", input.host, "--port", String(input.port), "--db", input.database]
    .map((argument) => `    <string>${xmlEscape(argument)}</string>`)
    .join("\n");
  // `RunAtLoad` + an unconditional `KeepAlive` already start on login and
  // relaunch after any exit (crash or update); the env keys the update timer.
  const autoUpdateXml =
    input.autoUpdate !== undefined
      ? `
  <key>EnvironmentVariables</key>
  <dict>
    <key>NIA_RELAY_AUTO_UPDATE</key>
    <string>${xmlEscape(input.autoUpdate)}</string>
  </dict>`
      : "";
  return `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>sh.nia.relay</string>
  <key>ProgramArguments</key>
  <array>
${argumentsXml}
  </array>${autoUpdateXml}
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

export function helpText(): string {
  return `nia-relay ${packageVersion()} — the self-hosted Nia relay

Usage:
  nia-relay [options]                 run the relay in the foreground
  nia-relay self-update [--check]     update to the latest npm version
  nia-relay systemd-unit [options]    print a systemd unit (Linux servers)
  nia-relay launchd-plist [options]   print a LaunchAgent (macOS)

Options:
  --host <addr>       bind address              (default ${DEFAULT_HOST}; env NIA_RELAY_HOST)
  --port <n>          TCP port                  (default ${DEFAULT_PORT}; env NIA_RELAY_PORT)
  --data-dir <dir>    data directory            (default ${DEFAULT_DATA_DIR})
  --db <path>         SQLite file               (default <data-dir>/relay.sqlite; env NIA_RELAY_DB)
  --auto-update <t>   update interval, e.g. 6h  (env NIA_RELAY_AUTO_UPDATE)
  --user <name>       service user, systemd-unit only (default nia)
  --check             self-update only: report, don't install
  -h, --help          this help
  -V, --version       print the version

Install as a service (auto-starts on boot and restarts on crash):
  sudo nia-relay systemd-unit --data-dir /var/lib/nia > /etc/systemd/system/nia-relay.service
  sudo systemctl enable --now nia-relay

  nia-relay launchd-plist > ~/Library/LaunchAgents/sh.nia.relay.plist
  launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/sh.nia.relay.plist

Self-update from the npm registry:
  sudo nia-relay self-update

Update automatically in the background (opt-in):
  nia-relay --auto-update 24h
`;
}

/** Run the relay until SIGINT/SIGTERM. */
export async function serve(options: ServeOptions): Promise<void> {
  // Loaded lazily: `--help`, `--version`, and the unit printers must not open
  // `node:sqlite` (or trip its experimental warning) just to print text.
  const { runRelay } = await import("./serve.ts");
  await runRelay(options);
}

export async function main(
  argv: readonly string[],
  env: NodeJS.ProcessEnv = process.env,
): Promise<void> {
  let command: Command;
  try {
    command = parseArgs(argv, env);
  } catch (error) {
    if (error instanceof UsageError) {
      console.error(`nia-relay: ${error.message}\n`);
      console.error(helpText());
      process.exitCode = 2;
      return;
    }
    throw error;
  }

  switch (command.kind) {
    case "help":
      console.log(helpText());
      return;
    case "version":
      console.log(packageVersion());
      return;
    case "systemd-unit":
      console.log(systemdUnit(command));
      return;
    case "launchd-plist":
      console.log(launchdPlist(command));
      return;
    case "self-update": {
      const result = await updateToLatest({
        current: packageVersion(),
        entry: entryScript(),
        install: !command.check,
      });
      switch (result.status) {
        case "up-to-date":
          console.log(`nia-relay ${result.current} is current`);
          return;
        case "update-available":
          console.log(`nia-relay ${result.latest} is available (running ${result.current})`);
          console.log("run `nia-relay self-update` (without --check) to install it");
          return;
        case "updated":
          console.log(`nia-relay updated ${result.current} -> ${result.latest}; restart it to load the new code`);
          return;
        case "offline":
          console.error("nia-relay: could not reach the npm registry");
          process.exitCode = 1;
          return;
        case "checkout":
          console.error(
            "nia-relay: not an npm install (source checkout); upgrade with `npm i -g nia-relay@latest` or `git pull`",
          );
          process.exitCode = 1;
          return;
        case "install-failed":
          console.error(`nia-relay: install failed: ${result.error}`);
          process.exitCode = 1;
          return;
      }
      return;
    }
    case "serve":
      await serve(command.options);
      return;
  }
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
