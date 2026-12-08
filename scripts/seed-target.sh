#!/usr/bin/env bash
# 从「内容最新的另一个 worktree 的 target」把依赖产物播种到当前 worktree 的 target，
# 用 APFS reflink（cp -c，写时复制）：秒级 + 0 额外磁盘，克隆后互不影响。
#
# 为什么能整体播种、不用精细区分依赖/workspace 产物：
#   * registry/git 依赖的编译指纹不含源码绝对路径，克隆过来后 cargo 判定命中、不重编；
#   * workspace 自己的 crate 指纹带源码绝对路径，不同 worktree 必然不同，克隆过来后
#     cargo 判 dirty、重编，产出新 hash 的文件覆盖旧孤儿——reflink 写时复制，重写
#     不连累种子目录。
#
# 只播种 deps/.fingerprint/build 三处（cargo 判定依赖命中的关键物）；incremental
# 缓存纯路径相关，不播。
#
# 用法：
#   scripts/seed-target.sh                     # 播种当前目录所在的工作区
#   scripts/seed-target.sh --if-empty          # 只在目标还是空的时候播（日常内循环用）
#   cd apps/zgx && ../../scripts/seed-target.sh # 播种 apps/zgx（独立 workspace）

set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
. "$ROOT/scripts/shared-target.sh"

only_if_empty=0
case "${1:-}" in
  --if-empty) only_if_empty=1 ;;
  "") ;;
  *) echo "用法: scripts/seed-target.sh [--if-empty]" >&2; exit 2 ;;
esac

dir="$(nia_target_dir . 2>/dev/null)" || {
  echo "算不出 target 目录（NIA_EXTERNAL_TARGET=0？）" >&2
  exit 1
}

# --if-empty：已经有编译产物就什么都不做。判断依据是 deps/ 里有没有 .rlib/.rmeta
# ——依赖编好了才会有这些；workspace 自己的 crate 编完也在这里，所以第一次
# 播种之后这个条件就成立，不会反复播。
if [ "$only_if_empty" = 1 ] && [ -d "$dir/debug/deps" ] \
   && ls "$dir"/debug/deps/*.rlib "$dir"/debug/deps/*.rmeta >/dev/null 2>&1; then
  echo "已有编译产物，跳过播种。"
  exit 0
fi

# 种子：同工作区下另一个已存在的 worktree target（挑最近编过的那个）
# 判断「最近」看 debug/.fingerprint 的 mtime——cargo 每编一个新 crate 都会往
# 那里加一条，顶层目录的 mtime 只在增删条目时变，常常停在很久以前。
seed_time() {
  local d="$1" probe
  for probe in "$d/debug/.fingerprint" "$d/release/.fingerprint" "$d/debug/deps" "$d"; do
    [ -d "$probe" ] || continue
    local m
    m="$(stat -f %m "$probe" 2>/dev/null || echo 0)"
    echo "$m"
    return 0
  done
  echo 0
}

parent="$(dirname "$dir")"
seed=""
for s in "$parent"/*/; do
  [ "${s%/}" != "$dir" ] || continue
  [ -d "$s/debug" ] || [ -d "$s/release" ] || continue
  if [ -z "$seed" ] || [ "$(seed_time "$s")" -gt "$(seed_time "$seed")" ]; then seed="$s"; fi
done
[ -n "$seed" ] || {
  echo "没有可播种的种子（$parent 下没有其它已构建的 worktree target）" >&2
  exit 0
}

echo "种子: $seed"
echo "目标: $dir"
mkdir -p "$dir"

n=0
for sub in debug release; do
  [ -d "$seed$sub" ] || continue
  for part in deps .fingerprint build; do
    [ -d "$seed$sub/$part" ] || continue
    [ -e "$dir/$sub/$part" ] && continue   # 已播种过的跳过
    mkdir -p "$dir/$sub"
    # -c = clonefile（APFS reflink）；同卷秒级、0 额外磁盘。跨卷/不支持时退化普通复制。
    cp -Rc "$seed$sub/$part" "$dir/$sub/" 2>/dev/null \
      || cp -Rp "$seed$sub/$part" "$dir/$sub/"
    n=$((n+1))
  done
done

echo "✓ 播种完成（$n 个目录）。本 worktree 下次编译将复用依赖产物。"