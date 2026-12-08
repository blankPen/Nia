#!/usr/bin/env bash
# 发布：把版本号（app + relay + tag）改齐，或者先看看下一个版本该是多少。
#
#   scripts/release.sh --suggest        # 分析上个 tag 以来的提交，建议下个版本号
#   scripts/release.sh <x.y.z>          # 改齐版本号：Cargo.toml、relay/package.json、两个 Cargo.lock
#
# 为什么要有这个脚本：发布出去的版本号三处必须**完全一致**——根 Cargo.toml
# 的 workspace 版本（app 的版本）、relay/package.json（npm 上 nia-relay 的
# 版本）、git tag（v<version>）。少改一处就是一次坏发布：release.yml 会因为
# tag 与 workspace 版本不符而失败，或者 npm 上多出一个与 app 不同号的
# nia-relay。手工改还容易漏 Cargo.lock——漏了的话 `cargo check --locked`
# 直接失败，CI 也过不去。
#
# 这个脚本只改文件，不提交、不打 tag、不推送：tag 推出去就收不回来
# （GitHub Release 的产物不可替换，npm 的版本号不可重发），那几步要人看着做。
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"

say() { printf '%s\n' "$*"; }
die() { printf '%s\n' "$*" >&2; exit 1; }

workspace_version() { grep -m1 '^version' Cargo.toml | sed 's/.*"\(.*\)".*/\1/'; }
relay_version() { node -p "require('./relay/package.json').version"; }

# 版本号比较：a 比 b 新则返回 0。都是 x.y.z。
version_gt() {
  local a="$1" b="$2" i
  local -a A B
  IFS=. read -r -a A <<<"$a"
  IFS=. read -r -a B <<<"$b"
  for i in 0 1 2; do
    [[ "${A[i]}" -gt "${B[i]}" ]] && return 0
    [[ "${A[i]}" -lt "${B[i]}" ]] && return 1
  done
  return 1
}

# 一个提交算哪一级变更。仓库的提交信息是「小节：事情」，所以先去掉小节。
# major = 破坏性（协议/存储不兼容、要迁移、老东西被移除）
# minor = 新功能（新代理、新设置、新命令、新的界面能力）
# patch = 修复与小改动（文案、UI 微调、文档、CI、测试、构建脚本）
classify() {
  local body="${1#*：}"
  case "$body" in
    *破坏*|*不兼容*|*不再支持*|*移除了*|*删除了*|*迁移*|*重写*|*breaking*|*incompatible*|*drop\ support*)
      printf 'major\n' ;;
    *新增*|*添加*|*加入了*|*引入*|*新功能*|*feature*|*add\ support*|*support\ for*)
      printf 'minor\n' ;;
    *) printf 'patch\n' ;;
  esac
}

bump() {
  local v="$1" kind="$2" major minor patch
  IFS=. read -r major minor patch <<<"$v"
  case "$kind" in
    major) printf '%s.0.0\n' "$((major + 1))" ;;
    minor) printf '%s.%s.0\n' "$major" "$((minor + 1))" ;;
    patch) printf '%s.%s.%s\n' "$major" "$minor" "$((patch + 1))" ;;
  esac
}

suggest() {
  local last_tag commits count kind level cur proposed
  last_tag="$(git describe --tags --abbrev=0 2>/dev/null || true)"
  if [[ -n "$last_tag" ]]; then
    commits="$(git log --reverse --format='%s' "$last_tag..HEAD")"
    say "上一个 tag：$last_tag"
  else
    commits="$(git log --reverse --format='%s')"
    say "还没有 tag，看全部提交"
  fi
  if [[ -z "$commits" ]]; then
    die "上一个 tag 之后没有提交，没什么可发的"
  fi
  count="$(printf '%s\n' "$commits" | wc -l | tr -d ' ')"
  say ""
  say "这 ${count} 个提交："
  kind=patch
  while IFS= read -r line; do
    [[ -z "$line" ]] && continue
    level="$(classify "$line")"
    case "$level" in
      major) kind=major ;;
      minor) [[ "$kind" != major ]] && kind=minor ;;
    esac
    printf '  %-5s %s\n' "$level" "$line"
  done <<<"$commits"
  cur="$(workspace_version)"
  proposed="$(bump "$cur" "$kind")"
  say ""
  say "当前 app 版本：$cur   最高的一级：$kind   建议下个版本：$proposed"
  say ""
  say "这只是关键词猜的。发之前把上面的提交看一遍——一句话说不清的改动，"
  say "按「用户能感知的影响」自己定级别（见 AGENTS.md「发布」）。"
}

apply() {
  local v="$1" old_app old_relay tmp dirty branch
  [[ "$v" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || die "版本号得是 x.y.z，比如 3.2.0（不给 pre-release tag）"
  dirty="$(git status --porcelain --untracked-files=no)"
  [[ -z "$dirty" ]] || die "工作区不干净，先提交或 stash 再改版本：
$dirty"
  old_app="$(workspace_version)"
  old_relay="$(relay_version)"
  branch="$(git branch --show-current)"
  [[ "$branch" == main ]] || say "提醒：现在不在 main 上（在 ${branch}）——发布前确认改动都该进 main。"
  if version_gt "$old_app" "$v" || [[ "$old_app" == "$v" ]]; then
    die "$v 不是比当前 app 版本（${old_app}）新的"
  fi
  if version_gt "$old_relay" "$v"; then
    die "$v 比 relay 当前的版本（${old_relay}）还小，npm 不让退版"
  fi

  # app 版本：workspace.package 的 version（根 Cargo.toml 里只有这一处行首 version）
  tmp="$(mktemp)"
  sed "s/^version = \".*\"/version = \"$v\"/" Cargo.toml >"$tmp"
  cat "$tmp" >Cargo.toml
  rm -f "$tmp"
  [[ "$(grep -c '^version = ' Cargo.toml)" == 1 ]] || die "Cargo.toml 里不止一处行首 version，改之前先看看"

  # relay 版本：npm version 会连 package-lock.json 一起改
  (cd relay && npm version --no-git-tag-version "$v" >/dev/null)

  # 两个 Cargo.lock 都带着 workspace 的版本号，得让 cargo 自己跟上
  cargo metadata --offline --format-version 1 >/dev/null \
    || cargo metadata --format-version 1 >/dev/null
  (cd apps/zgx && cargo metadata --offline --format-version 1 >/dev/null \
    || cargo metadata --format-version 1 >/dev/null)

  # 三处一致，两个 lock 也真的齐了
  [[ "$(workspace_version)" == "$v" ]] || die "Cargo.toml 的版本没改成 $v"
  [[ "$(relay_version)" == "$v" ]] || die "relay/package.json 的版本没改成 $v"
  cargo metadata --locked --offline --format-version 1 >/dev/null \
    || die "Cargo.lock 没跟上，cargo check --locked 会失败"
  (cd apps/zgx && cargo metadata --locked --offline --format-version 1 >/dev/null) \
    || die "apps/zgx/Cargo.lock 没跟上"

  say ""
  say "版本号改齐了："
  say "  Cargo.toml            $old_app → $v"
  say "  relay/package.json    $old_relay → $v"
  say "  Cargo.lock / apps/zgx/Cargo.lock  已跟上"
  say ""
  say "接着（tag 推出去就收不回来，看清楚了再推）："
  say "  git commit -am 'Nia: 版本升到 $v'"
  say "  git tag -a v$v -m 'v$v'"
  say "  git push origin main && git push origin v$v"
}

case "${1:-}" in
  --suggest) suggest ;;
  "") die "用法: scripts/release.sh --suggest | scripts/release.sh <x.y.z>" ;;
  -*) die "用法: scripts/release.sh --suggest | scripts/release.sh <x.y.z>" ;;
  *) apply "$1" ;;
esac
