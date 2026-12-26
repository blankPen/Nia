#!/usr/bin/env bash
# Local phase-one sample. Use an empty path on the external volume.
set -euo pipefail
cd "$(dirname "$0")/.."
mkdir "${1:?provide a new directory}"
out=$(cd "$1" && pwd)
python3 -B scripts/tauri_baseline.py index --out "$out/index.json"
python3 -B scripts/tauri_baseline.py isolate --out "$out/pair"
scripts/tauri-capture.sh "$out/shots"
python3 -B apps/zgx/tools/theme_usage.py --zgx "$HOME/zgx-cli/bin/zgx" > "$out/theme.json"
sample_ui() {
    scripts/dev.sh ui "$2" > "$out/$1.log" 2>&1
    grep -E '^[1-9][0-9]* passed, 0 failed' "$out/$1.log"
}
sample_ui tab 'Issues tab'
sample_ui issues 'issue'
sample_ui worker 'worker chats stay'
sample_ui quote 'an attached passage'
sample_ui reduce 'Reduce motion in Appearance'
sample_ui drafts 'drafts, models and sends'
sample_ui width 'everything open fits'
source scripts/shared-target.sh
nia_use_target apps/zgx
unset NIA_ZGX_TEST_UI
(
    cd apps/zgx
    sample_rust() {
        local log="$out/$1.log"
        shift
        cargo test --locked --bin nia-zgx -- "$@" > "$log" 2>&1
        grep -E 'test result: ok. [1-9][0-9]* passed' "$log"
    }
    sample_rust system links::tests:: keybindings::tests::
    sample_rust split a_split_is_kept_across
    for test in the_panel_s_content the_sidebar_s_content typing_in_a_long_draft; do
        sample_rust "$test" "$test"
    done
    export SLIDE_PIXELS="$out/slide" SLIDE_MESSAGES=3
    sample_rust slide slide_bench_tests::slide_pixels --ignored
    gzip -1 "$out"/slide/*.rgba
    for name in stream stream-2 stream-3; do
        cargo test --locked --release --test streaming_cost -- --ignored --nocapture > "$out/$name.log" 2>&1
    done
)
python3 -B scripts/tauri_measure.py "$out" > "$out/measurements.json"
