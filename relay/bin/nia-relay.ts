#!/usr/bin/env node
// `nia-relay` — the self-hosted Nia relay (zero dependencies).
//
//   nia-relay                         run it (127.0.0.1:28641, ~/.nia/relay.sqlite)
//   nia-relay startup install         bind it to the machine's boot (launchd/systemd)
//   nia-relay systemd-unit            print a unit for a Linux server
//   nia-relay launchd-plist           print a LaunchAgent for macOS
//
// Node ≥ 22.18 runs this TypeScript directly (type stripping + node:sqlite).

import { main } from "../src/cli.ts";

await main(process.argv.slice(2));
