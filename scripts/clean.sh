#!/usr/bin/env bash
# 回收磁盘：worktree、构建产物、cargo 的 git 缓存。
#
# 为什么需要这个脚本：Nia 的每个会话都在自己的 git worktree 里干活，而每
# worktree 一份独立的 cargo target 放在扩展盘上（见 scripts/shared-target.sh）。
# worktree 用完不收，磁盘就一路涨——本机曾经三十来个 worktree 吃掉 370 GB，
# 内置盘 245 GB 的容器被压到只剩 20 GB。
#
#   scripts/clean.sh                 # 只报告，不动任何东西
#   scripts/clean.sh worktrees       # 删掉「分支已合入 main 且工作区干净」的 worktree
#   scripts/clean.sh targets         # 删掉已删除 worktree 在扩展盘上遗留的 target 目录
#   scripts/clean.sh cargo-cache     # 删掉 cargo git 缓存里没人再引用的旧 rev
#   scripts/clean.sh scratch         # 删掉测试留在临时目录里的空壳（跑挂了的那些）
#   scripts/clean.sh all             # 以上全部
#
# 删 worktree 只删工作区目录，分支和远端都不动（远端分支默认保留）。
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"

dry=1
what="${1:-report}"
case "$what" in
  report|dry) dry=1 ;;
  worktrees|targets|cargo-cache|scratch|all) dry=0 ;;
  *) echo "用法: scripts/clean.sh [report|worktrees|targets|cargo-cache|scratch|all]" >&2; exit 2 ;;
esac

say() { printf '%s\n' "$*"; }

# --- 已合入 main 的分支 ---
merged_branches() {
  # 有合并 PR 的分支（squash 合并后分支不再是 main 的祖先，所以查 PR）
  if command -v gh >/dev/null 2>&1; then
    gh pr list --state merged --limit 200 --json headRefName \
      2>/dev/null | python3 -c 'import json,sys; [print(p["headRefName"]) for p in json.load(sys.stdin)]' || true
  fi
  # 直接合进 main 的分支
  git branch --merged origin/main --format='%(refname:short)' 2>/dev/null || true
}

# --- 1. worktree ---
clean_worktrees() {
  local list branch dirty
  list="$(git worktree list --porcelain | grep '^worktree ' | cut -d' ' -f2-)"
  say "== worktree =="
  while read -r path; do
    [ -n "$path" ] || continue
    [ "$path" = "$root" ] && continue
    branch="$(git -C "$path" rev-parse --abbrev-ref HEAD 2>/dev/null || echo '?')"
    dirty="$(git -C "$path" status --porcelain 2>/dev/null | wc -l | tr -d ' ')"
    local merged=0
    if printf '%s\n' "$merged_list" | grep -qxF "$branch"; then merged=1; fi
    local size
    size="$(du -sh "$path" 2>/dev/null | cut -f1)"
    if [ "$merged" = 1 ] && [ "$dirty" = 0 ]; then
      say "  可删  $size  $branch  $path"
      if [ "$dry" = 0 ]; then
        git worktree remove --force "$path" && say "        已删除"
      fi
    else
      say "  保留  $size  $branch  $path  ($([ "$dirty" != 0 ] && echo "有未提交改动" || echo "未合入 main"))"
    fi
  done <<<"$list"
  [ "$dry" = 0 ] && { git worktree prune; say "  已 prune"; }
  say ""
}

# --- 2. 已删除 worktree 在扩展盘上遗留的独立 target 目录 ---
clean_targets() {
  say "== 构建产物 =="
  . "$root/scripts/shared-target.sh"
  local cache common repo base
  cache="$(nia_cache_root)"
  common="$(git -C "$root" rev-parse --path-format=absolute --git-common-dir 2>/dev/null)" \
    || { say "  不是 git 仓库"; say ""; return 0; }
  repo="$(printf '%s' "$common" | shasum -a 256 | cut -c1-12)"
  base="$cache/cargo-target/$repo"
  [ -d "$base" ] || { say "  没有 $base"; say ""; return 0; }

  # 现有 worktree 的路径哈希集合（与 nia_worktree_hash 同一算法）
  local existing
  existing="$(git -C "$root" worktree list --porcelain 2>/dev/null \
    | grep '^worktree ' | cut -d' ' -f2- \
    | while IFS= read -r p; do nia_worktree_hash "$p" 2>/dev/null; done | sort -u)"

  local ws wt_dir wt size
  for ws in "$base/root" "$base/apps/zgx"; do
    [ -d "$ws" ] || continue
    for wt_dir in "$ws"/*/; do
      [ -d "$wt_dir" ] || continue
      wt="$(basename "$wt_dir")"
      # 只认 12 位 hex 目录名，跳过 .mig 等过渡目录
      case "$wt" in
        [0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f]) ;;
        *) continue ;;
      esac
      size="$(du -sh "$wt_dir" 2>/dev/null | cut -f1)"
      if printf '%s\n' "$existing" | grep -qxF "$wt"; then
        say "  保留  $size  $wt_dir"
      else
        say "  可清  $size  $wt_dir"
        if [ "$dry" = 0 ]; then rm -rf "$wt_dir" && say "        已清理"; fi
      fi
    done
  done
  say ""
}

# --- 3. cargo 的 git 缓存：没人再引用的 rev ---
# cargo 的布局是 ~/.cargo/git/checkouts/<仓库>-<url哈希>/<短 rev>/，
# 换一次 rev 就多一个子目录，从不自动清理——本机 zgx 一度攒了 4 份共 7 GB。
clean_cargo_cache() {
  say "== cargo git 缓存 =="
  local checkout="$HOME/.cargo/git/checkouts"
  [ -d "$checkout" ] || { say "  没有 $checkout"; say ""; return 0; }
  # 仓库里现在引用到的 rev
  local refs
  refs="$(grep -rhoE 'rev = "[0-9a-f]{7,40}"' --include='Cargo.toml' "$root" 2>/dev/null \
          | grep -oE '[0-9a-f]{7,40}' | sort -u || true)"
  local d sub name size keep
  for d in "$checkout"/*/; do
    [ -d "$d" ] || continue
    name="$(basename "$d")"
    for sub in "$d"*/; do
      [ -d "$sub" ] || continue
      local rev
      rev="$(basename "$sub")"
      size="$(du -sh "$sub" 2>/dev/null | cut -f1)"
      keep=0
      local r
      for r in $refs; do
        case "$rev" in "${r:0:7}"*) keep=1 ;; esac
      done
      if [ "$keep" = 1 ]; then
        say "  保留  $size  $name/$rev"
      else
        say "  可删  $size  $name/$rev"
        if [ "$dry" = 0 ]; then rm -rf "$sub" && say "        已删除"; fi
      fi
    done
    # 空掉的仓库目录一并删掉
    if [ "$dry" = 0 ] && [ -z "$(ls -A "$d" 2>/dev/null)" ]; then rmdir "$d" 2>/dev/null || true; fi
  done
  say ""
}

# --- 4. 测试留下的临时目录 ---
# 桌面端的测试以前每个用例都在临时目录里造一份自己的存储（几十 MB），跑完
# 也不收——本机曾攒下六百多个空壳，几十 GB。现在用例结束时会自己带走
# （apps/zgx/src/test_scratch.rs），这里收的是跑挂了、被 kill 掉的那次留下的。
clean_scratch() {
  say "== 测试临时目录 =="
  local dirs=("${TMPDIR:-/tmp}")
  # ~/.zshrc 把 TMPDIR 指到扩展盘上；两处都扫。
  [ -d "/Volumes/Data2/nia-cache/tmp" ] && dirs+=("/Volumes/Data2/nia-cache/tmp")
  local d name matches=() size kb total=0 shown=0
  for d in "${dirs[@]}"; do
    [ -d "$d" ] || continue
    for name in "$d"/zgx-* "$d"/nia-zgx-*; do
      [ -e "$name" ] || continue
      # 这些是 app 自己运行时用的，不动。
      case "${name##*/}" in
        nia-zgx-appshots|nia-zgx-terminals|nia-zgx-pasted|nia-zgx-sound-*|zgx-dev-plugins-*) continue ;;
      esac
      matches+=("$name")
    done
  done
  for name in "${matches[@]+"${matches[@]}"}"; do
    size="$(du -sh "$name" 2>/dev/null | cut -f1)"
    kb="$(du -sk "$name" 2>/dev/null | cut -f1)"
    total=$((total + ${kb:-0}))
    if [ "$shown" -lt 20 ]; then say "  可清  $size  $name"; shown=$((shown+1)); fi
  done
  say "  共 ${#matches[@]} 个，合计 $((total / 1024)) MB$([ "${#matches[@]}" -gt 20 ] && say "（只列了前 20 个）")"
  if [ "$dry" = 0 ]; then
    for name in "${matches[@]+"${matches[@]}"}"; do rm -rf "$name"; done
    say "  已清理 ${#matches[@]} 个"
  fi
  say ""
}

merged_list="$(merged_branches | sort -u)"
case "$what" in
  report) merged_list="$(merged_branches | sort -u)"; clean_worktrees; clean_targets; clean_cargo_cache; clean_scratch ;;
  worktrees) clean_worktrees ;;
  targets) clean_targets ;;
  cargo-cache) clean_cargo_cache ;;
  scratch) clean_scratch ;;
  all) clean_worktrees; clean_targets; clean_cargo_cache; clean_scratch ;;
esac
