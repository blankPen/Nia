// Running the relay from the CLI: one long-lived process, with a clean
// SIGINT/SIGTERM shutdown. Kept apart from `cli.ts` so printing help or a
// service unit never opens the database.

import { mkdirSync } from "node:fs";
import { dirname } from "node:path";
import { entryScript, packageVersion, type ServeOptions } from "./cli.ts";
import { createRelay } from "./server.ts";
import { parseInterval, updateToLatest } from "./updater.ts";

export async function runRelay(options: ServeOptions): Promise<void> {
  mkdirSync(dirname(options.database), { recursive: true });
  const relay = createRelay({ database: options.database });
  const url = await relay.listen(options.port, options.host);
  console.log(`[relay] listening on ${url} (db: ${options.database})`);

  let closing = false;
  let autoUpdateTimer: NodeJS.Timeout | undefined;
  let firstCheckTimer: NodeJS.Timeout | undefined;
  const shutdown = (signal: string, exitCode = 0): void => {
    if (closing) return;
    closing = true;
    console.log(`[relay] ${signal}: closing`);
    if (autoUpdateTimer !== undefined) clearInterval(autoUpdateTimer);
    if (firstCheckTimer !== undefined) clearTimeout(firstCheckTimer);
    // Long-lived sockets can hold `server.close()` open; let them drain
    // briefly, then leave anyway (SQLite is WAL, so an exit is safe).
    const exit = setTimeout(() => process.exit(exitCode), 3000);
    exit.unref();
    relay
      .close()
      .catch(() => {})
      .finally(() => {
        try {
          relay.db.close();
        } catch {
          // already closed
        }
        process.exit(exitCode);
      });
  };

  // Opt-in auto-update: check the registry on a timer, and when a new npm
  // version is out, install it and exit cleanly. The supervisor (systemd
  // `Restart=always` / launchd `KeepAlive`) relaunches the new code. Only an
  // npm-installed copy is touched; a source checkout logs and stays put.
  if (options.autoUpdate !== undefined) {
    const intervalSecs = parseInterval(options.autoUpdate) ?? 86400;
    let updating = false;
    const runCheck = async (): Promise<void> => {
      if (updating || closing) return;
      updating = true;
      try {
        const result = await updateToLatest({
          current: packageVersion(),
          entry: entryScript(),
        });
        switch (result.status) {
          case "updated":
            console.log(
              `[relay] auto-update: ${result.current} -> ${result.latest}; restarting to load it`,
            );
            // Exit non-zero: a clean exit is not a failure, and a unit with
            // `Restart=on-failure` would leave the relay down instead of
            // bringing up the new code.
            shutdown("auto-update", 70);
            break;
          case "install-failed":
            console.warn(`[relay] auto-update: install failed (${result.error}); will retry`);
            break;
          case "checkout":
            console.warn("[relay] auto-update: not an npm install (source checkout); skipping");
            break;
          case "offline":
            console.warn("[relay] auto-update: could not reach the npm registry; will retry");
            break;
          case "update-available":
            console.log(`[relay] auto-update: ${result.latest} is published; installing`);
            break;
          case "up-to-date":
            console.log(`[relay] auto-update: ${result.current} is current`);
            break;
        }
      } catch (error) {
        console.warn("[relay] auto-update check failed", error);
      } finally {
        updating = false;
      }
    };
    firstCheckTimer = setTimeout(() => void runCheck(), 30_000);
    firstCheckTimer.unref();
    autoUpdateTimer = setInterval(() => void runCheck(), intervalSecs * 1000);
    autoUpdateTimer.unref();
    console.log(`[relay] auto-update enabled (every ${options.autoUpdate})`);
  }

  process.once("SIGINT", () => shutdown("SIGINT"));
  process.once("SIGTERM", () => shutdown("SIGTERM"));
}
