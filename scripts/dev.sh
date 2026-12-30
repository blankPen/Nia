#!/usr/bin/env bash
# 本地内循环的快速路径（给人，也给 agent）。CI 用什么见 scripts/ci/。
#
#   scripts/dev.sh check <crate>...             cargo check --locked -p ... --lib
#   scripts/dev.sh test <crate> [filter]        cargo nextest run -p <crate> --lib
#                                               （装了 nextest 就用它：并行、每用例独立进程、
#                                                按 CI 的 ci profile 排除慢测、flaky 重试；
#                                                没装则退回 cargo test + 同样的 --skip 清单）
#   scripts/dev.sh bin <crate> <test-bin> [filter]
#                                               cargo test --locked -p <crate> --test <test-bin>
#   scripts/dev.sh check-test <crate> <test-bin>
#                                               cargo check --locked -p <crate> --test <test-bin>
#                                               （只做类型检查，不链接）
#   scripts/dev.sh warm <crate>                 预编译 <crate> 的 lib 测试二进制
#   scripts/dev.sh affected                     按工作区改动，check 受影响的 crate 与测试
#   scripts/dev.sh ui <过滤>                    apps/zgx: zgx test ui <过滤>（必填，别跑全量）
#   scripts/dev.sh shots <标签> <AUDIT_SHOTS> [基分支]
#                                               apps/zgx: 离屏渲染截图到
#                                               ignore/shots/<标签>/after（给了基分支
#                                               再用基分支的 UI 渲一份 before/）
#   scripts/dev.sh zgx-check                    apps/zgx: cargo check --locked --bin nia-zgx
#   scripts/dev.sh zgx-check-test               apps/zgx: 连 #[cfg(test)] 里的代码一起检查
#   scripts/dev.sh relay                        relay: npm test
#
# 为什么有这些子命令：见 AGENTS.md「速度」一节。要点是**选择编译范围**——
# 裸 `cargo test -p <crate>` 会编译该 crate 的全部集成测试二进制（nia-engine
# 有 64 个，每个都要链接一遍引擎），而 --lib 只编 lib 测试二进制；`cargo check`
# 不产 codegen、不链接。
#
# 有 cargo-nextest 就用它（并行、每用例独立进程、慢测按 CI 的 ci profile 排除、
# flaky 重试）；没装就退回 cargo test，用同一份清单以 --skip 排除慢测。
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"

# 构建产物：每 worktree 独立一份 target（见 scripts/shared-target.sh），但都放
# 扩展盘；依赖产物靠 scripts/seed-target.sh 用 reflink 播种复用。设
# NIA_EXTERNAL_TARGET=0 可回到「target 长在 worktree 内」的 cargo 默认。
. "$root/scripts/shared-target.sh"

# 与 scripts/ci/nextest.toml 的 ci profile 对齐；libtest 的 --skip 是子串匹配。
skips=(
  "doc_host::sync_lifecycle_tests::forty_eight_"
  "doc_host::sync_lifecycle_tests::cold_jobs_get_a_real_timed_turn_without_any_writer_ending"
  "doc_host::sync_lifecycle_tests::slow_checkpoints_survive_idle_grace_with_all_slots_occupied"
  "an_app_server_that_keeps_dying_reports_what_it_printed"
  "a_discovered_server_is_probed_once_not_every_cycle"
  "authentication_callbacks_receive_no_discovery_connections"
)
skip_args=()
for s in "${skips[@]}"; do skip_args+=(--skip "$s"); done

if [ "${NIA_DEV_NO_NEXTEST:-0}" != 1 ] && command -v cargo-nextest >/dev/null 2>&1; then
  nextest=1
else
  nextest=0
fi

usage() { sed -n '2,23p' "$0" | sed 's/^# \{0,1\}//'; exit 2; }

# 新 worktree 第一次编译前，先从别的 worktree 播种依赖产物（reflink，秒级、
# 0 额外磁盘）——否则 registry + git(zgx) 依赖要整个重编一遍。已经有产物就
# 自动跳过（seed-target.sh --if-empty 自己去判）。
seed_if_empty() {
  local d="${1:-$PWD}"
  ( cd "$d" && "$root/scripts/seed-target.sh" --if-empty ) >/dev/null 2>&1 || true
}

# 指向本 worktree 的独立 target，并顺带把依赖产物播种过来。
prepare() {
  nia_use_target "${1:-$root}"
  seed_if_empty "${1:-$root}"
}

case "${1:-}" in
  check)
    shift
    [ $# -gt 0 ] || usage
    prepare "$root"
    args=(); for c in "$@"; do args+=(-p "$c"); done
    nia_cargo_exec cargo check --locked "${args[@]}" --lib
    ;;
  test)
    shift
    [ $# -gt 0 ] || usage
    prepare "$root"
    crate="$1"; shift
    if [ "$nextest" = 1 ]; then
      # ci profile：和 CI 的 PR 档同一份过滤（慢测、soak 测被排除）
      args=(cargo nextest run --config-file scripts/ci/nextest.toml --profile ci
            -p "$crate" --lib)
      [ $# -gt 0 ] && args+=(-E "test($1)")
      nia_cargo_exec "${args[@]}"
    fi
    nia_cargo_exec cargo test --locked -p "$crate" --lib -- "${skip_args[@]}" "$@"
    ;;
  bin)
    shift
    [ $# -ge 2 ] || usage
    prepare "$root"
    crate="$1"; bin="$2"; shift 2
    if [ "$nextest" = 1 ]; then
      args=(cargo nextest run --config-file scripts/ci/nextest.toml --profile ci
            -p "$crate" --test "$bin")
      [ $# -gt 0 ] && args+=(-E "test($1)")
      nia_cargo_exec "${args[@]}"
    fi
    nia_cargo_exec cargo test --locked -p "$crate" --test "$bin" -- "${skip_args[@]}" "$@"
    ;;
  check-test)
    shift
    [ $# -eq 2 ] || usage
    prepare "$root"
    nia_cargo_exec cargo check --locked -p "$1" --test "$2"
    ;;
  warm)
    shift
    [ $# -eq 1 ] || usage
    prepare "$root"
    nia_cargo_exec cargo test --locked -p "$1" --lib --no-run
    ;;
  affected)
    prepare "$root"
    nia_cargo_exec python3 -I "$root/scripts/dev/affected.py" "$root"
    ;;
  ui)
    shift
    # 全量约 10 分钟；按用例名过滤，别默认跑全部。
    [ $# -ge 1 ] && [ -n "$1" ] || { echo "用法: scripts/dev.sh ui <用例名过滤>" >&2; exit 2; }
    cli="${ZGX_CLI:-}"
    if [ -z "$cli" ]; then
      if [ -x "$HOME/zgx-cli/bin/zgx" ]; then cli="$HOME/zgx-cli/bin/zgx"; else cli="zgx"; fi
    fi
    cd apps/zgx
    exec "$cli" test ui "$1"
    ;;
  shots)
    # 离屏截图（apps/zgx/src/audit_shots.rs）：不开窗口、不要录屏权限。
    # 输出在 worktree 的 ignore/shots/<标签>/（/ignore/ 已 gitignore），
    # 回复里用 ![说明](ignore/shots/<标签>/after/<名字>.png) 直接内嵌。
    shift
    [ $# -ge 2 ] && [ -n "$1" ] && [ -n "$2" ] || usage
    label="$1"; shots="$2"; base="${3:-}"
    case "$label" in
      /*|*..*) echo "标签不能是绝对路径或含 ..：$label" >&2; exit 2 ;;
    esac
    prepare "$root/apps/zgx"
    out="$root/ignore/shots/$label"
    run_shots() {
      local dest="$1" ui="${2:-}"
      mkdir -p "$dest"
      if [ -n "$ui" ]; then
        ( cd "$root/apps/zgx" && export NIA_ZGX_UI="$ui" AUDIT_OUT="$dest" AUDIT_SHOTS="$shots" \
          && nia_cargo_exec cargo test --locked --bin nia-zgx audit_shots -- --ignored --nocapture )
      else
        ( cd "$root/apps/zgx" && export AUDIT_OUT="$dest" AUDIT_SHOTS="$shots" \
          && nia_cargo_exec cargo test --locked --bin nia-zgx audit_shots -- --ignored --nocapture )
      fi
    }
    run_shots "$out/after"
    if [ -n "$base" ]; then
      tmp="$(mktemp -d "${TMPDIR:-/tmp}/nia-shots.XXXXXX")"
      trap 'rm -rf "$tmp"' EXIT
      if git -C "$root" archive "$base" apps/zgx/ui | tar -x -C "$tmp"; then
        if ! run_shots "$out/before" "$tmp/apps/zgx/ui"; then
          echo "shots: before 渲染失败（基分支 $base 的 UI 里可能没有这个 fixture）；after 已输出到 $out/after" >&2
          exit 1
        fi
      else
        echo "shots: 取不到基分支 $base 的 apps/zgx/ui" >&2
        exit 1
      fi
    fi
    ;;
  zgx-check)
    prepare "$root/apps/zgx"
    cd apps/zgx
    nia_cargo_exec cargo check --locked --bin nia-zgx
    ;;
  zgx-check-test)
    # 连 #[cfg(test)] 里的代码一起类型检查（桌面端的用例代码多，改它时用这个）
    prepare "$root/apps/zgx"
    cd apps/zgx
    nia_cargo_exec cargo check --locked --bin nia-zgx --tests
    ;;
  relay)
    cd relay
    exec npm test
    ;;
  *) usage ;;
esac
