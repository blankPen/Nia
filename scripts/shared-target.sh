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
  repo="$(printf '%s' "$common" | shasum -a 256 | cut -c1-12)"
  wt="$(nia_worktree_hash "${1:-.}")" || return 1

  printf '%s/cargo-target/%s/%s/%s' "$(nia_cache_root)" "$repo" "$rel" "$wt"
}

nia_use_target() {
  local dir
  dir="$(nia_target_dir "${1:-.}")" || return 0
  mkdir -p "$dir" 2>/dev/null || return 0
  export CARGO_TARGET_DIR="$dir"
}