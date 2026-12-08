#!/usr/bin/env bash
# The apps/zgx tests CI runs (.github/workflows/zgx-tests.yml), with the known
# failures in scripts/ci/zgx-known-failures.txt let through:
#
#   scripts/ci/test-zgx.sh rust      cargo test --bin nia-zgx (its unit tests,
#                                    src/plugins/*_tests.rs among them), the
#                                    known ones skipped by exact name
#   scripts/ci/test-zgx.sh tests     cargo test --test '*' (apps/zgx/tests/*.rs,
#                                    the app's integration tests), every binary
#                                    run however others fail (--no-fail-fast),
#                                    the known ones skipped by exact name
#   scripts/ci/test-zgx.sh ui [zgx]  zgx test ui (the Luau UI tests), with the
#                                    zgx CLI given or on PATH; fails on any FAIL
#                                    not listed, and names listed ones that pass
#                                    (the flaky ones among them may pass: that
#                                    is not a fix, and is not named)
#
# `ui` takes the CLI and then, optionally, the scenarios to run (each one a
# filter `zgx test ui` takes: what runs is the union of what they match). It
# is how a pull request runs a few of them without waiting for the whole
# suite; a listed failure that those scenarios don't reach is not taken for a
# pass, and no notice asks for its line to be deleted.
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
known="$root/scripts/ci/zgx-known-failures.txt"

listed() { sed -n "s/^$1: //p" "$known"; }

# The platform the failures are listed by: macos, linux. (A platform the
# known failures name nothing for lets no failure through.)
platform() {
  case "$(uname -s)" in
    Darwin) echo macos ;;
    Linux) echo linux ;;
    *) echo "unknown-$(uname -s)" ;;
  esac
}

case "${1:-}" in
  rust)
    skips=()
    while IFS= read -r name; do skips+=(--skip "$name"); done < <(listed rust)
    cd "$root/apps/zgx"
    # (`${a[@]+…}`: an empty list under `set -u`, which macOS's bash 3.2
    # calls unbound.)
    exec cargo test --locked --bin nia-zgx -- --exact ${skips[@]+"${skips[@]}"}
    ;;
  tests)
    skips=()
    while IFS= read -r name; do skips+=(--skip "$name"); done < <(listed tests)
    cd "$root/apps/zgx"
    exec cargo test --locked --no-fail-fast --test '*' -- --exact ${skips[@]+"${skips[@]}"}
    ;;
  ui)
    shift
    zgx="zgx"
    if [ "$#" -gt 0 ]; then zgx="$1"; shift; fi
    log="$(mktemp)"
    cd "$root/apps/zgx"
    status=0
    if [ "$#" -gt 0 ]; then
      # (The scenarios given, one filter each: `zgx test ui` takes a single
      # filter, so what runs is the union of what they match.)
      for scenario in "$@"; do
        before="$(grep -cE '^(ok|FAIL) ' "$log" || true)"
        "$zgx" test ui "$scenario" 2>&1 | tee -a "$log" | grep -vE '^warning: Luau was built with its asserts' || status=$?
        after="$(grep -cE '^(ok|FAIL) ' "$log" || true)"
        if [ "$after" -eq "$before" ]; then
          echo "::error::the scenario '$scenario' matched no test"
          exit 1
        fi
      done
    else
      "$zgx" test ui 2>&1 | tee "$log" | grep -vE '^warning: Luau was built with its asserts' || status=$?
    fi
    # `FAIL <name> (<file>)`
    failed="$(sed -n 's/^FAIL \(.*\) ([^()]*)$/\1/p' "$log" | sort -u)"
    # The stable known failures, the flaky ones (which may also pass; that
    # is not a fix, so only the stable ones are reported as having been
    # fixed), and the ones only this platform fails (the other platform
    # runs them: a failure there is a new one, and fails the job).
    stable="$(listed luau | sort -u)"
    here="$(listed "luau-$(platform)" | sort -u)"
    expected="$(printf '%s\n%s\n%s\n' "$stable" "$(listed luau-flaky)" "$here" | grep . | sort -u)"
    new="$(comm -23 <(printf '%s\n' "$failed") <(printf '%s\n' "$expected") | sed '/^$/d')"
    fixed="$(comm -13 <(printf '%s\n' "$failed") <(printf '%s\n%s\n' "$stable" "$here") | sed '/^$/d')"
    ran="$(grep -cE '^(ok|FAIL) ' "$log" || true)"
    echo "zgx test ui: $ran tests, $(printf '%s' "$failed" | grep -c . || true) failed"
    # (A listed failure the scenarios didn't reach is not a pass: no notice
    # asks for its line to be deleted.)
    if [ -n "$fixed" ] && [ "$#" -eq 0 ]; then
      echo "::notice::known zgx UI failures that passed (delete them from scripts/ci/zgx-known-failures.txt):"
      printf '  %s\n' "$fixed"
    fi
    if [ -n "$new" ]; then
      echo "::error::zgx UI tests that failed and aren't known failures:"
      printf '  %s\n' "$new"
      exit 1
    fi
    # Failed for something other than tests (no tests ran, a crash).
    if [ "$ran" -eq 0 ] || { [ "$status" -ne 0 ] && [ -z "$failed" ]; }; then
      echo "::error::zgx test ui exited $status with no test failures to show for it"
      exit 1
    fi
    ;;
  *)
    echo "usage: $0 rust | tests | ui [zgx] [scenario…]" >&2
    exit 2
    ;;
esac
