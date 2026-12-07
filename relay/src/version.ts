// This relay's own version: read from the `package.json` the running copy of
// the sources belongs to — the package's `src/`, or the compiled `dist/` tree
// two directories down. A published package and a repository checkout both
// answer the same way, and a copy without a manifest reports `0.0.0` rather
// than failing to start.

import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

let cached: string | undefined;

/** The version in the package this file belongs to (source or compiled). */
export function packageVersion(): string {
  // `/health` is polled: the manifest is read once, not once per request.
  if (cached !== undefined) return cached;
  try {
    let dir = dirname(fileURLToPath(import.meta.url));
    for (let depth = 0; depth < 4; depth += 1) {
      try {
        const manifest = JSON.parse(
          readFileSync(join(dir, "package.json"), "utf8"),
        ) as { name?: string; version?: string };
        if (manifest.name === "nia-relay") {
          cached = manifest.version ?? "0.0.0";
          return cached;
        }
      } catch {
        // no manifest at this level
      }
      dir = dirname(dir);
    }
  } catch {
    // fall through to the placeholder
  }
  cached = "0.0.0";
  return cached;
}
