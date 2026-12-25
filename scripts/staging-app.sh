#!/usr/bin/env bash
# Nia (apps/zgx) as a development build: it starts its own engine, on port
# 28871 with its data in ~/.nia-staging (apps/zgx/src/engine/manager.rs), and
# pairs with whatever relay NIA_RELAY_URL names (the default one without it).
# It runs beside an installed Nia, whose engine (port 28654, ~/.nia) it never
# uses.
#
#   scripts/staging-app.sh            # build the engine and the app, then open it
#   scripts/staging-app.sh gallery    # any of the app's launch words (apps/zgx/README.md)
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
# A shell inside Nia carries the installed app's settings (its data dir,
# port): the build's own defaults hold only without them. NIA_RELAY_URL is
# left as given, so a run can point at another relay.
unset NIA_APP NIA_ORIGIN NIA_MANAGED_ENGINE NIA_DATA_DIR NIA_IPC_PORT \
  NIA_RELAY_URL NIA_IPC_TOKEN NIA_IPC_TOKEN_FILE

# The engine it starts, built as releases build it (no Luau asserts).
(cd "$ROOT" && LUAU_CXXFLAGS=-DNDEBUG cargo build --release -p nia --bin nia-engine)
cd "$ROOT/apps/zgx"
NIA_ZGX_ENGINE_BIN="$ROOT/target/release/nia-engine" exec cargo run --release -- "${@:-main}"
