#!/usr/bin/env bash
# 快速启动开发版桌面 app（apps/zgx），最大化复用共享 target 里已编好的产物，
# 并且把「引擎 + app 一起开发」收成一条命令：
#
#   make dev    引擎(增量重编) → 引擎真重编了就停掉旧引擎进程 → app(增量重编) → 起 app
#
# 各步都是增量的，没改动就是秒过：
#   * 只改 apps/zgx/src（app 的 Rust）→ 引擎那步 no-op，只重编 app。
#   * 只改 apps/zgx/ui（Luau）→ 热重载，连重编都不用，起着的 app 里即时生效。
#   * 改了 crates/* 或 apps/nia（引擎侧）→ 引擎增量重编，并停掉还占着 28871 的
#     旧引擎进程，让 app 起来重新 spawn 新的（否则会连到旧引擎、看不到改动）。
#
# 它顺手解决共享 target 的错位：app 写死只找 <仓库根>/target/debug/nia-engine
# （apps/zgx/src/engine/manager.rs:281），而共享 target 把引擎编到了仓库外；
# 这里把引擎 symlink 到 app 找的位置，manager 的默认逻辑就能命中。
#
# 用法：
#   scripts/dev-app.sh            # 起主窗口（launch word: main）
#   scripts/dev-app.sh gallery    # 其它 launch word（apps/zgx/README.md）
#   scripts/dev-app.sh engine     # 只重编引擎 + 停掉旧引擎进程，不起 app
#
# 环境变量：
#   NIA_ZGX_ENGINE_BIN=<path>    直接用这个引擎，跳过查找
#   NIA_EXTERNAL_TARGET=0     target 长回 worktree 内（不 symlink 到扩展盘目录）

set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

. "$ROOT/scripts/shared-target.sh"

LINK="$ROOT/target/debug/nia-engine"          # app 写死找这里（manager.rs:281）
DEV_PORT=28871                                # dev 引擎的端口（生产是 28654，别碰）

# 找引擎产物，优先级：显式 NIA_ZGX_ENGINE_BIN > 共享 target(debug→release)
# > 工作区 target/debug。找不到返回非零。
locate_engine() {
  if [ -n "${NIA_ZGX_ENGINE_BIN:-}" ]; then
    [ -x "$NIA_ZGX_ENGINE_BIN" ] || { echo "NIA_ZGX_ENGINE_BIN 指向的文件不可执行: $NIA_ZGX_ENGINE_BIN" >&2; exit 1; }
    printf '%s\n' "$NIA_ZGX_ENGINE_BIN"; return 0
  fi
  local dir p
  if dir="$(nia_target_dir . 2>/dev/null)"; then
    for p in debug release; do
      [ -x "$dir/$p/nia-engine" ] && { printf '%s\n' "$dir/$p/nia-engine"; return 0; }
    done
  fi
  [ -x "$ROOT/target/debug/nia-engine" ] && { printf '%s\n' "$ROOT/target/debug/nia-engine"; return 0; }
  return 1
}

# 引擎这次是否真的重编了（用引擎二进制 mtime 判断：首次出现或 mtime 变了 = 重编）。
ENGINE_REBUILT=0

build_engine() {
  local eng before=0 after=0
  eng="$(locate_engine 2>/dev/null || true)"
  [ -n "$eng" ] && before="$(stat -f %m "$eng" 2>/dev/null || echo 0)"

  # 根 workspace 的 target（本 worktree 独立那份）+ 依赖产物播种。
  nia_use_target "$ROOT"
  ( cd "$ROOT" && "$ROOT/scripts/seed-target.sh" --if-empty ) >/dev/null 2>&1 || true

  # 输出直接进终端：编译进度、报错、还有 "Blocking waiting for file lock" 都能看见。
  cargo build --locked -p nia --bin nia-engine

  eng="$(locate_engine 2>/dev/null || true)"
  [ -z "$eng" ] && { echo "编译后仍找不到 nia-engine" >&2; return 1; }
  after="$(stat -f %m "$eng" 2>/dev/null || echo 0)"
  if [ "$before" = 0 ] || [ "$after" != "$before" ]; then
    ENGINE_REBUILT=1
  fi
  return 0
}

# 把引擎放到 app 找的位置。
symlink_engine() {
  local engine
  engine="$(locate_engine)" || { echo "编译后仍找不到 nia-engine，检查 NIA_EXTERNAL_TARGET" >&2; exit 1; }
  if [ "$engine" != "$LINK" ]; then
    mkdir -p "$(dirname "$LINK")"
    ln -sfn "$engine" "$LINK"
    echo "→ 引擎 symlink: $LINK -> $engine" >&2
  fi
  echo "✓ 引擎: $engine" >&2
}

# 停掉还占着 DEV_PORT 的旧 dev 引擎（只动 28871，不碰生产 28654），等端口释放。
stop_old_engine() {
  local pid i
  if [ -n "$(lsof -ti :$DEV_PORT 2>/dev/null)" ]; then
    pid="$(lsof -ti :$DEV_PORT 2>/dev/null | tr '\n' ' ')"
    echo "→ 引擎刚重编，停掉旧 dev 引擎进程 (pid $pid)…" >&2
    kill $pid 2>/dev/null || true
    for i in 1 2 3 4 5 6 7 8 9 10; do
      [ -z "$(lsof -ti :$DEV_PORT 2>/dev/null)" ] && break
      sleep 0.5
    done
  fi
}

case "${1:-}" in
  engine)
    build_engine
    symlink_engine
    if [ "$ENGINE_REBUILT" = 1 ]; then stop_old_engine; fi
    exit 0
    ;;
esac

# 默认：引擎 + app 一起增量重编，然后起 app。
build_engine
symlink_engine
if [ "$ENGINE_REBUILT" = 1 ]; then
  stop_old_engine
fi
cd "$ROOT/apps/zgx"
# apps/zgx 是独立 workspace（有自己 Cargo.lock），要用它自己那份 target。
nia_use_target "$ROOT/apps/zgx"
( cd "$ROOT/apps/zgx" && "$ROOT/scripts/seed-target.sh" --if-empty ) >/dev/null 2>&1 || true
exec cargo run --release -- "${@:-main}"