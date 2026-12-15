// Self-updating the relay from the npm registry, with no dependencies.
//
// The relay ships as `nia-relay` with a prebuilt `dist/` tree, so `npm install
// -g nia-relay@latest` is the whole upgrade: no build step runs on install.
// Auto-update is opt-in (`--auto-update <interval>`, `NIA_RELAY_AUTO_UPDATE`)
// and only ever applies to an npm-installed copy — a source checkout is left
// alone, because `npm i -g` would install a *different* copy next to it.
// The install targets the prefix that copy is installed under, so it replaces
// the running copy instead of landing in the caller's default prefix.

import { spawn } from "node:child_process";
import { existsSync } from "node:fs";
import { dirname, join, sep } from "node:path";

export type UpdateStatus =
  | "up-to-date"
  | "update-available"
  | "updated"
  | "offline"
  | "checkout"
  | "install-failed";

export interface UpdateResult {
  status: UpdateStatus;
  current: string;
  latest?: string;
  error?: string;
}

export interface UpdateToLatestOptions {
  /** The version the running copy reports (`packageVersion()`). */
  current: string;
  /** The resolved entry script (`entryScript()`); used to detect an npm install. */
  entry?: string;
  /** Whether to actually install. `false` only checks and reports. */
  install?: boolean;
  /** Injectable for tests; defaults to the npm registry. */
  fetchLatest?: () => Promise<string | null>;
  /** Injectable for tests; defaults to `npm install -g`. */
  runInstall?: (to: string, prefix?: string) => Promise<void>;
}

/**
 * Order two `x.y.z` versions. Returns `-1` (a older), `0` (equal), or `1`
 * (a newer). A pre-release (`0.5.0-rc.1`) sorts before its own release.
 * Anything without a numeric `x.y.z` prefix compares as `0.0.0`.
 */
export function compareVersions(a: string, b: string): number {
  const [an, bn] = [parts(a), parts(b)];
  for (let i = 0; i < 3; i += 1) {
    if (an[i]! < bn[i]!) return -1;
    if (an[i]! > bn[i]!) return 1;
  }
  const aPre = a.includes("-");
  const bPre = b.includes("-");
  if (aPre && !bPre) return -1;
  if (!aPre && bPre) return 1;
  return 0;
}

function parts(version: string): [number, number, number] {
  const match = /^(\d+)\.(\d+)\.(\d+)/.exec(version.trim());
  if (match === null) return [0, 0, 0];
  return [Number(match[1]), Number(match[2]), Number(match[3])];
}

/**
 * The newest `nia-relay` version on npm, or `null` when the registry cannot
 * be reached. The fetch is bounded and quiet: an offline relay just skips.
 */
export async function latestPublishedVersion(): Promise<string | null> {
  try {
    const response = await fetch("https://registry.npmjs.org/nia-relay/latest", {
      signal: AbortSignal.timeout(15_000),
    });
    if (!response.ok) return null;
    const body = (await response.json()) as { version?: unknown };
    return typeof body.version === "string" ? body.version : null;
  } catch {
    return null;
  }
}

/**
 * Whether `entry` lives inside an npm-installed `node_modules/nia-relay` tree.
 * A source checkout's `bin/nia-relay.ts` (or any non-npm copy) answers false,
 * which is what keeps auto-update from `npm i -g`-ing over a checkout.
 */
export function isNpmInstall(entry: string): boolean {
  const partsList = entry.split(sep);
  for (let i = partsList.indexOf("node_modules"); i !== -1; i = partsList.indexOf("node_modules", i + 1)) {
    if (partsList[i + 1] === "nia-relay") return true;
  }
  return false;
}

/**
 * The npm prefix the running copy lives under, derived from its entry path.
 *
 * npm's global layout is `<prefix>/lib/node_modules/<pkg>` on POSIX and
 * `<prefix>/node_modules/<pkg>` on Windows, so the prefix is the directory
 * above `node_modules` (or above its `lib`).
 *
 * This matters: `npm install -g` without `--prefix` writes to the *invoking
 * user's* default prefix, which is not necessarily where this copy lives
 * (`sudo npm i -g` → `/usr/local`, but the service runs as another user with
 * another prefix). The new version would then land next to the running copy
 * instead of replacing it, and the service would keep serving the old code
 * across every restart.
 */
export function npmPrefix(entry: string): string | null {
  const segments = entry.split(sep);
  const index = segments.indexOf("node_modules");
  if (index === -1) return null;
  const end = index > 0 && segments[index - 1] === "lib" ? index - 1 : index;
  if (end <= 0) return null;
  const prefix = segments.slice(0, end).join(sep);
  return prefix.length > 0 ? prefix : sep;
}

/**
 * The `npm` to run. A service's `PATH` is minimal (launchd and systemd give
 * a short list), so the `npm` next to the running `node` is preferred; it is
 * the one that shares the prefix the copy is installed under.
 */
export function npmCommand(): string {
  const override = process.env.NIA_RELAY_NPM?.trim();
  if (override !== undefined && override.length > 0) return override;
  const sibling = join(
    dirname(process.execPath),
    process.platform === "win32" ? "npm.cmd" : "npm",
  );
  if (existsSync(sibling)) return sibling;
  return "npm";
}

/**
 * `npm install -g [--prefix <prefix>] nia-relay@<version>`, inheriting stdio
 * so progress shows. The prefix is the one the running copy is installed
 * under, so the install replaces *this* copy instead of landing in the
 * invoking user's default prefix.
 */
export function installNpmLatest(to: string, prefix?: string): Promise<void> {
  const args = ["install", "-g", "--no-audit", "--no-fund"];
  if (prefix !== undefined) args.push("--prefix", prefix);
  args.push(`nia-relay@${to}`);
  return new Promise((resolve, reject) => {
    const child = spawn(npmCommand(), args, {
      stdio: "inherit",
    });
    child.on("error", reject);
    child.on("exit", (code) => {
      if (code === 0) resolve();
      else reject(new Error(`npm install exited with code ${code}`));
    });
  });
}

/**
 * Run one self-update cycle: check, compare, and — when `install` is set —
 * upgrade an npm-installed copy. Pure side effects are behind
 * `fetchLatest`/`runInstall` so both the CLI (`self-update`) and the timer
 * (`serve --auto-update`) share one path, and tests can inject fakes.
 */
export async function updateToLatest(options: UpdateToLatestOptions): Promise<UpdateResult> {
  const current = options.current;
  const fetchLatest = options.fetchLatest ?? latestPublishedVersion;
  const latest = await fetchLatest();
  if (latest === null) return { status: "offline", current };
  if (compareVersions(current, latest) >= 0) {
    return { status: "up-to-date", current, latest };
  }
  // A check-only run reports the newer version without touching the disk.
  if (options.install === false) return { status: "update-available", current, latest };
  if (options.entry !== undefined && !isNpmInstall(options.entry)) {
    return { status: "checkout", current, latest };
  }
  const runInstall = options.runInstall ?? installNpmLatest;
  // Install into the prefix *this* copy lives under, not the invoking user's
  // default one — otherwise the new version lands beside the running copy and
  // the service keeps serving the old code across restarts.
  const prefix = options.entry !== undefined ? npmPrefix(options.entry) : null;
  try {
    await runInstall(latest, prefix ?? undefined);
  } catch (error) {
    return {
      status: "install-failed",
      current,
      latest,
      error: error instanceof Error ? error.message : String(error),
    };
  }
  return { status: "updated", current, latest };
}

/**
 * Parse an interval like `30s`, `6h`, `1d`, or a bare number of seconds.
 * Returns seconds, or `null` when the string is not an interval.
 */
export function parseInterval(value: string): number | null {
  const match = /^\s*(\d+)\s*([smhd]?)\s*$/i.exec(value);
  if (match === null) return null;
  const amount = Number(match[1]);
  const unit = (match[2] || "s").toLowerCase();
  const factor = { s: 1, m: 60, h: 3600, d: 86400 }[unit]!;
  return amount * factor;
}