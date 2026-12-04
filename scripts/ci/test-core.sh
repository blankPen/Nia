#!/usr/bin/env bash
# The Linux Rust tests that used to run as separate `cargo test` invocations in
# session-sync-regressions, cursor-compatibility and preview-tests, as ONE
# build and ONE nextest run (separate invocations recompiled the same
# dependency graph with different feature sets).
#
# Same coverage as the old invocations:
#   nia-harness  every test binary (cursor-compatibility ran `-p nia-harness`
#                  plus `--test pi_rpc` with native-fixture; native-fixture only
#                  adds the pi_rpc fixture binaries, so it is on for the whole build)
#   nia-preview  every test binary (preview-tests)
#   nia-doc      lib + persistence and memory regressions + attachments_roundtrip
#   nia-sync, nia-update   lib only (session-sync-regressions)
#   nia-cli, nia-launch, nia-notify   `nia`'s command line, the engine
#                  helper's start-up and the nia:// links, shared by the apps
#   nia-engine   lib + the integration tests named below (plugin_services: the
#                  plugin host's services, end to end; also on macOS in zgx-tests.yml). Engine has many other
#                  integration binaries (live agents etc.) that no workflow ran, so
#                  they are listed instead of globbed to avoid compiling them.
#   voice (moved from voice-tests.yml offline-linux, which ran them as 14 separate
#   `cargo test` builds): nia-voice-media, nia-voice-session and nia-orb
#                  lib, nia-proto lib `voice` tests, nia-mcp lib, nia-rpc
#                  device_room, engine voice_runtime and device_routing. They need no
#                  audio stack, and harness already depends on all of them.
#   nia-voice    lib: dictation's capture, worker and download tests (fake
#                  microphones and models). It builds transcribe.cpp (CMake) and
#                  CPAL (ALSA), both installed for this job.
# nextest does not run doctests; these crates have none (their doc comments
# contain no Rust code blocks).
# Extra arguments are passed to nextest (the nightly job adds `--release`).
# NEXTEST_PROFILE=ci (pull requests and main) leaves out the slow and soak tests
# that scripts/ci/nextest.toml lists; the nightly runs use the default profile.
set -euo pipefail
cd "$(dirname "$0")/../.."

# Test binaries that run nothing on Linux are left out: they would still be
# compiled and linked. Windows-only files (#![cfg(windows)]), and files whose
# every test is #[ignore]d because it needs a live service or a real CLI.
skip=" codex_availability windows_native managed_install muse_account_live pi_live real_acp_lifecycle real_quiet_survey coordinator "
tests=()
for f in crates/harness/tests/*.rs crates/preview/tests/*.rs crates/doc/tests/*.rs; do
  name="$(basename "$f" .rs)"
  [[ "$skip" == *" $name "* ]] || tests+=(--test "$name")
done
# `misc` (harness, engine and preview): the small suites, one binary each.
# The orb geometry tests live in nia-orb's `geometry`. `restart_hook`
# stays a binary of its own: the hook it checks is process-wide.
for t in misc geometry session_publication restart_resume side_chats message_queue voice_runtime device_routing device_room plugin_services restart_hook; do
  tests+=(--test "$t")
done

exec cargo nextest run --config-file scripts/ci/nextest.toml --locked --no-fail-fast \
  -p nia-harness -p nia-engine -p nia-sync -p nia-update -p nia-doc -p nia-preview \
  -p nia-mcp -p nia-proto -p nia-rpc -p nia-orb -p nia-voice-session -p nia-voice-media \
  -p nia-cli -p nia-launch -p nia-notify -p nia-voice \
  --features nia-harness/native-fixture \
  --lib --bins "${tests[@]}" \
  -E 'not ((package(nia-proto) & not test(voice)) | (package(nia-rpc) & kind(lib)))' "$@"
