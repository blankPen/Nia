// Self-updating the relay from the npm registry, with no dependencies.
//
// The relay ships as `nia-relay` with a prebuilt `dist/` tree, so `npm install
// -g nia-relay@latest` is the whole upgrade: no build step runs on install.
// Auto-update is opt-in (`--auto-update <interval>`, `NIA_RELAY_AUTO_UPDATE`)
// and only ever applies to an npm-installed copy — a source checkout is left
// alone, because `npm i -g` would install a *different* copy next to it.

import { spawn } from "node:child_process";
import { sep } from "node:path";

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
  runInstall?: (to: string) => Promise<void>;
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

/** `npm install -g nia-relay@<version>`, inheriting stdio so progress shows. */
export function installNpmLatest(to: string): Promise<void> {
  return new Promise((resolve, reject) => {
    const child = spawn("npm", ["install", "-g", `nia-relay@${to}`], {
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
  try {
    await runInstall(latest);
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