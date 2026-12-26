#!/usr/bin/env bash
# Pin the inputs. Each run must write into a new evidence directory.
set -euo pipefail
cd "$(dirname "$0")/.."
pin=$(python3 -B -c 'from scripts.tauri_baseline import PIN; print(PIN)')
if [[ -n $(git status --porcelain --untracked-files=all -- apps/zgx crates Cargo.toml Cargo.lock) ]] ||
   ! git diff --quiet "$pin" HEAD -- apps/zgx crates Cargo.toml Cargo.lock; then
    echo "ZGX sources differ from $pin" >&2
    exit 1
fi
mkdir "${1:?pass an unused output directory}"
out=$(cd "$1" && pwd)
source scripts/shared-target.sh
nia_use_target apps/zgx
cd apps/zgx
../../scripts/seed-target.sh --if-empty
unset NIA_ZGX_TEST_UI AUDIT_WAIT_MS AUDIT_BACKDROP AUDIT_LIGHT
export AUDIT_SCALE=2 AUDIT_TEXT_LANGUAGE=en
{ echo "$pin"; uname -smr; cargo -V; rustc -V; } > "$out/build.txt"
for theme in dark light; do
    if [[ $theme == light ]]; then export AUDIT_LIGHT=1; fi
    export AUDIT_SHOTS="shell@1200x800|!theme_$theme,chat@960x640|!theme_$theme,gallery:composer@1240x820"
    for run in 1 2; do
        export AUDIT_OUT="$out/$theme-$run"
        log="$AUDIT_OUT.log"
        cargo test --locked --bin nia-zgx audit_shots -- --ignored --nocapture >"$log" 2>&1 || { tail -20 "$log"; exit 1; }
        grep -q 'test result: ok. 1 passed' "$log"
        for view in shell chat gallery-composer; do test -s "$AUDIT_OUT/$view.png"; done
    done
done
cd "$out"
shasum -a 256 */*.png > SHA256SUMS
