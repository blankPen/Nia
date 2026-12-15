// The `nia-relay` command: run the relay, bind it to the machine's boot, or
// print a service unit for it.
//
// The package is zero-dependency and ships the TypeScript sources; Node ≥ 22.18
// runs them natively (`node:sqlite`, type stripping). Everything here is a thin
// shell over `server.ts` so `node src/server.ts` keeps working unchanged.

import { realpathSync } from "node:fs";
import { join } from "node:path";
import {
  DEFAULT_DATA_DIR,
  DAEMON_ACTIONS,
  launchdPlist,
  realDaemonHost,
  restartInstalledService,
  runDaemon,
  systemdUnit,
  type DaemonAction,
  type DaemonOptions,
} from "./daemon.ts";
import { parseInterval, updateToLatest } from "./updater.ts";
import { packageVersion } from "./version.ts";

export const DEFAULT_HOST = "0.0.0.0";
export const DEFAULT_PORT = 27641;
/// The systemd unit's data directory (`DEPLOY.md`'s production layout).
export const SYSTEMD_DATA_DIR = "/var/lib/nia";

export { DEFAULT_DATA_DIR, launchdPlist, systemdUnit };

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
  | { kind: "daemon"; action: DaemonAction; options: DaemonOptions }
  | { kind: "self-update"; check: boolean; restart: boolean }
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
  let daemonAction: DaemonAction = "install";
  const first = args[0];
  if (first !== undefined && !first.startsWith("-")) {
    args.shift();
    if (
      first === "systemd-unit" ||
      first === "launchd-plist" ||
      first === "self-update" ||
      first === "daemon"
    ) {
      command = first;
    } else if (first === "help") {
      return { kind: "help" };
    } else {
      throw new UsageError(`unknown command: ${first}`);
    }
  }
  if (command === "daemon") {
    // `nia-relay daemon` alone installs; an explicit action word follows it.
    const next = args[0];
    if (next !== undefined && !next.startsWith("-")) {
      if (!DAEMON_ACTIONS.includes(next as DaemonAction)) {
        throw new UsageError(
          `unknown daemon action: ${next} (expected ${DAEMON_ACTIONS.join(", ")})`,
        );
      }
      daemonAction = next as DaemonAction;
      args.shift();
    }
  }

  let host = env.NIA_RELAY_HOST ?? DEFAULT_HOST;
  let rawPort = env.NIA_RELAY_PORT ?? String(DEFAULT_PORT);
  let database = env.NIA_RELAY_DB;
  let dataDir: string | undefined;
  let user = env.NIA_RELAY_USER ?? "nia";
  let autoUpdate = env.NIA_RELAY_AUTO_UPDATE?.trim() || undefined;
  let check = false;
  let restart = true;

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
      case "--no-restart":
        restart = false;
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
    return { kind: "self-update", check, restart };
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
  if (command === "daemon") {
    return {
      kind: "daemon",
      action: daemonAction,
      options: {
        host,
        port,
        database: resolved,
        dataDir: directory,
        env: serviceEnvFrom(env),
        ...(autoUpdate !== undefined ? { autoUpdate } : {}),
        ...(env.XDG_CONFIG_HOME !== undefined
          ? { xdgConfigHome: env.XDG_CONFIG_HOME }
          : {}),
      },
    };
  }
  return { kind: "serve", options };
}

/**
 * The `NIA_RELAY_*` variables the service should inherit: the pepper, the
 * proxy flag, the metrics token — whatever the operator had set when they
 * installed the service. The ones the unit already spells out (host, port,
 * database, auto-update) are left out; they are arguments, not environment.
 */
function serviceEnvFrom(env: NodeJS.ProcessEnv): Record<string, string> {
  const taken = new Set([
    "NIA_RELAY_HOST",
    "NIA_RELAY_PORT",
    "NIA_RELAY_DB",
    "NIA_RELAY_AUTO_UPDATE",
  ]);
  const captured: Record<string, string> = {};
  for (const [key, value] of Object.entries(env)) {
    if (value === undefined) continue;
    if (!key.startsWith("NIA_RELAY_") || taken.has(key)) continue;
    captured[key] = value;
  }
  return captured;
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

export function helpText(): string {
  return `nia-relay ${packageVersion()} — the self-hosted Nia relay

Usage:
  nia-relay [options]                 run the relay in the foreground
  nia-relay daemon [action] [options] bind the relay to the machine's boot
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
  --no-restart        self-update only: install, but don't restart the service
  -h, --help          this help
  -V, --version       print the version

Run it at boot, without touching a service file by hand:
  nia-relay daemon install      # macOS: a LaunchAgent; Linux: a systemd user unit
  nia-relay daemon status       # is it running?
  nia-relay daemon uninstall    # stop it and remove the unit
  nia-relay daemon restart      # reload it after a change
  nia-relay daemon start | stop

The service starts with your user session (Linux: add
\`loginctl enable-linger $USER\` to start it at boot without one) and
relaunches the relay after a crash. The host, port and database it runs with
are the ones you pass here; other NIA_RELAY_* variables (the pepper, the
proxy flag) are carried over into the service.

Install as a system service instead (root-owned, behind a reverse proxy):
  sudo nia-relay systemd-unit --data-dir /var/lib/nia > /etc/systemd/system/nia-relay.service
  sudo systemctl enable --now nia-relay

  nia-relay launchd-plist > ~/Library/LaunchAgents/sh.nia.relay.plist
  launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/sh.nia.relay.plist

Self-update from the npm registry:
  sudo nia-relay self-update

It installs into the npm prefix this copy is under (so it replaces this copy,
not a neighbour), and restarts the installed service afterwards.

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
      console.log(
        systemdUnit({
          ...command,
          node: process.execPath,
          entry: entryScript(),
        }),
      );
      return;
    case "launchd-plist":
      console.log(
        launchdPlist({
          ...command,
          node: process.execPath,
          entry: entryScript(),
        }),
      );
      return;
    case "daemon": {
      try {
        const lines = runDaemon(
          command.action,
          command.options,
          realDaemonHost({ node: process.execPath, entry: entryScript() }),
        );
        for (const line of lines) console.log(line);
      } catch (error) {
        console.error(`nia-relay: ${error instanceof Error ? error.message : String(error)}`);
        process.exitCode = 1;
      }
      return;
    }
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
        case "updated": {
          console.log(`nia-relay updated ${result.current} -> ${result.latest}`);
          if (!command.restart) {
            console.log("restart it to load the new code (`nia-relay daemon restart`)");
            return;
          }
          // The new code is on disk; the running process still has the old
          // one in memory. Restart the service that is installed, so the
          // update takes effect without a manual restart.
          try {
            const lines = restartInstalledService(
              realDaemonHost({ node: process.execPath, entry: entryScript() }),
            );
            if (lines === undefined) {
              console.log("no installed service found — restart the relay to load the new code");
              return;
            }
            for (const line of lines) console.log(line);
          } catch (error) {
            console.error(
              `nia-relay: installed, but the service did not restart: ${
                error instanceof Error ? error.message : String(error)
              }`,
            );
            console.error("restart it to load the new code (`nia-relay daemon restart`)");
            process.exitCode = 1;
          }
          return;
        }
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
          console.error(
            "the service user must be able to write the npm prefix the relay is installed under",
          );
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
