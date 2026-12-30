#!/usr/bin/env bash
# 每 worktree 一份独立的 cargo target 目录（放在扩展盘，不占内置盘），并支持从
# 已构建的其它 worktree 播种依赖产物——见 scripts/seed-target.sh。
#
# 为什么不再「共享」target：共享同一目录会给所有 worktree 的 cargo 排上一把全局
# 文件锁（不同 worktree 的 cargo 互相 Blocking waiting for file lock），后台 agent
# 的构建会彼此阻塞；而本仓库自己的 crate 是 path 依赖、编译指纹带绝对路径，共享
# 目录下它们照样各编一份、同目录并存占盘。改成每 worktree 独立 target、靠 reflink
# 播种依赖产物，既去掉锁，又保住 registry + git(含 zgx) 依赖跨 worktree 复用。
#
# 用法：
#   . scripts/shared-target.sh      # 定义函数
#   nia_use_target .                # 把 CARGO_TARGET_DIR 指向本 worktree 的独立目录
#   nia_target_dir .                # 只算出目录，不改环境
#   nia_worktree_hash .             # worktree 根绝对路径的短哈希（目录键）
#
# 回到 cargo 默认（target 就在 worktree 内）：export NIA_EXTERNAL_TARGET=0
#
# 目录键：<缓存根>/cargo-target/<仓库哈希>/<工作区>/<worktree哈希>
#   <仓库哈希>    = git common dir 的 sha256 前 12 位（同一仓库所有 worktree 相同）
#   <工作区>      = workspace 清单相对 worktree 根的位置（root 或 apps/zgx）
#   <worktree哈希> = worktree 根绝对路径的 sha256 前 12 位（path 依赖的指纹就按它走）

nia_cache_root() {
  if [ -n "${NIA_CACHE_ROOT:-}" ]; then
    printf '%s' "$NIA_CACHE_ROOT"
  elif [ -d /Volumes/Data2 ] && [ -w /Volumes/Data2 ]; then
    printf '%s' "/Volumes/Data2/nia-cache"
  else
    printf '%s' "$HOME/.cache/nia"
  fi
}

# 仓库哈希：git common dir 的 sha256 前 12 位（同一仓库所有 worktree 相同）。
nia_repo_hash() {
  local common
  common="$(git -C "${1:-.}" rev-parse --path-format=absolute --git-common-dir 2>/dev/null)" || return 1
  [ -n "$common" ] && [ -d "$common" ] || return 1
  printf '%s' "$common" | shasum -a 256 | cut -c1-12
}

nia_worktree_hash() {
  local top
  top="$(git -C "${1:-.}" rev-parse --show-toplevel 2>/dev/null)" || return 1
  top="$(cd "$top" && pwd -P)"
  printf '%s' "$top" | shasum -a 256 | cut -c1-12
}

nia_target_dir() {
  [ "${NIA_EXTERNAL_TARGET:-1}" = "1" ] || return 1
  command -v cargo >/dev/null 2>&1 || return 1

  local common top ws rel repo wt
  common="$(git -C "${1:-.}" rev-parse --path-format=absolute --git-common-dir 2>/dev/null)" || return 1
  [ -n "$common" ] && [ -d "$common" ] || return 1
  top="$(git -C "${1:-.}" rev-parse --show-toplevel 2>/dev/null)" || return 1
  ws="$(cd "${1:-.}" && cargo locate-project --workspace --message-format plain 2>/dev/null)" || return 1
  [ -n "$ws" ] || return 1

  rel="${ws#"$top"}"
  rel="${rel%/Cargo.toml}"
  rel="${rel#/}"
  [ -n "$rel" ] || rel="root"
  repo="$(nia_repo_hash "${1:-.}")" || return 1
  wt="$(nia_worktree_hash "${1:-.}")" || return 1

  printf '%s/cargo-target/%s/%s/%s' "$(nia_cache_root)" "$repo" "$rel" "$wt"
}

nia_use_target() {
  local dir
  dir="$(nia_target_dir "${1:-.}")" || return 0
  mkdir -p "$dir" 2>/dev/null || return 0
  export CARGO_TARGET_DIR="$dir"
}

# 同一 target 目录上的 cargo 调用用排他锁串行（scripts/target-lock.py）：
# 多个 worker 万一指向同一个 target（或用户自己设了 CARGO_TARGET_DIR），
# 后来的先在锁上排队等待、定期输出心跳，拿到锁再 exec，不会因抢锁直接失败。
# 锁文件 <target>/.nia-cargo.lock 与 cargo 自己的 build 锁分开，不打架。
#
#   nia_target_lock_file          打印当前 target 的锁文件路径
#   nia_cargo_exec <cmd> [args]   在锁下 exec 命令（取代裸 exec cargo）
#
# NIA_CARGO_LOCK_TIMEOUT=秒 设等锁上限（默认 0 = 一直等）；进程退出锁自动释放。
#
# 锁的落点要看 cargo 实际往哪儿写：
#   * 标准 cargo：CARGO_TARGET_DIR（或 <worktree>/target）下一个 .nia-cargo.lock；
#   * huacnlee/cargo fork（本机装了，$CARGO_HOME/targets/shared-deps 是标志）：
#     fork 忽略 CARGO_TARGET_DIR，所有 worktree 都编进 $CARGO_HOME/targets/nia-*
#     和 shared-deps，所以锁必须放在那里、按仓库哈希分，才串得住同一仓库的
#     worker；否则每个 worktree 各算各的锁，等于没锁。
nia_target_lock_file() {
  local cargo_home="${CARGO_HOME:-$HOME/.cargo}"
  if [ -d "$cargo_home/targets/shared-deps" ]; then
    local repo
    repo="$(nia_repo_hash "${1:-.}" 2>/dev/null)" || repo=""
    [ -n "$repo" ] || repo="global"
    printf '%s/targets/.nia-cargo-lock-%s' "$cargo_home" "$repo"
    return
  fi
  local dir="${CARGO_TARGET_DIR:-${1:-$PWD}/target}"
  printf '%s/.nia-cargo.lock' "$dir"
}

nia_cargo_exec() {
  local lock="${NIA_CARGO_LOCK_FILE:-$(nia_target_lock_file)}"
  mkdir -p "$(dirname "$lock")" 2>/dev/null || true
  local timeout="${NIA_CARGO_LOCK_TIMEOUT:-0}"
  if command -v python3 >/dev/null 2>&1; then
    NIA_CARGO_LOCK_FILE="$lock" exec python3 -I "$(dirname "${BASH_SOURCE[0]}")/target-lock.py" \
      --lock "$lock" --timeout "$timeout" -- "$@"
  elif command -v flock >/dev/null 2>&1; then
    if [ "$timeout" != 0 ]; then
      exec flock -w "$timeout" "$lock" "$@"
    fi
    exec flock "$lock" "$@"
  else
    echo "target-lock: 没有 python3/flock，跳过排队直接执行" >&2
    exec "$@"
  fi
}