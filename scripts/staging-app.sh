#!/usr/bin/env bash
# Nia (apps/zgx) against the staging edge: a development build, which signs
# in through staging (https://staging.nia.sh, WorkOS's test environment)
# and starts its own engine for it, on port 28871 with its data in
# ~/.nia-staging (apps/zgx/src/engine/manager.rs). It runs beside an
# installed Nia, whose engine (port 28654, ~/.nia) it never uses.
#
#   scripts/staging-app.sh            # build the engine and the app, then open it
#   scripts/staging-app.sh gallery    # any of the app's launch words (apps/zgx/README.md)
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
# A shell inside Nia carries the installed app's settings (its edge, data
# dir, port, sign-in client): the build's staging defaults hold only without them.
unset NIA_APP NIA_ORIGIN NIA_MANAGED_ENGINE NIA_DATA_DIR NIA_IPC_PORT \
  NIA_EDGE_URL NIA_WORKOS_CLIENT_ID NIA_CALLBACK_PORT NIA_IPC_TOKEN NIA_IPC_TOKEN_FILE

# The engine it starts, built as releases build it (no Luau asserts).
(cd "$ROOT" && LUAU_CXXFLAGS=-DNDEBUG cargo build --release -p nia --bin nia-engine)
cd "$ROOT/apps/zgx"
NIA_ZGX_ENGINE_BIN="$ROOT/target/release/nia-engine" exec cargo run --release -- "${@:-main}"
