#!/usr/bin/env bash
# 发布：把 GitHub Release 的附件复制到 GitCode 上的同名 release。
#
#   scripts/gitcode-release.sh --tag v3.4.0 --dir <附件目录> [--repo 2401_85238660/Nia]
#
# 为什么要有这个脚本：GitHub 上的 release 是原件，但国内用户走 GitCode 更顺
# （gitcode.com/2401_85238660/Nia 是这份仓库的国内镜像）。发布时把同一批附件
# 原样搬过去，国内用户就能在同一个版本号下拿到同一批文件——附件是同一份二进制，
# 两边的下载链接指向不同的托管，但内容一样。
#
# 认证：GitCode 私人令牌，放在环境变量 GITCODE_TOKEN 里（CI 里是 secret）。
# 没有令牌就跳过（exit 0）：镜像是发布之后的另一份拷贝，GitHub 那边发不出去才是
# 发布失败，镜像不该把它拖下水。
#
# 幂等：release 已存在就不重建；附件已存在就跳过。所以失败后重跑是安全的。
set -euo pipefail

api_base="${GITCODE_API_BASE:-https://api.gitcode.com/api/v5}"
repo="${GITCODE_REPO:-2401_85238660/Nia}"
tag=""
dir=""
commit="${GITCODE_COMMIT:-}"
name=""
body=""
wait_tag=0

say() { printf '%s\n' "$*"; }
die() { printf '%s\n' "$*" >&2; exit 1; }

while [ $# -gt 0 ]; do
  case "$1" in
    --tag) tag="${2:?--tag needs a value}"; shift 2 ;;
    --dir) dir="${2:?--dir needs a value}"; shift 2 ;;
    --repo) repo="${2:?--repo needs a value}"; shift 2 ;;
    --commit) commit="${2:?--commit needs a value}"; shift 2 ;;
    --name) name="${2:?--name needs a value}"; shift 2 ;;
    --body) body="${2:?--body needs a value}"; shift 2 ;;
    --wait-tag) wait_tag="${2:?--wait-tag needs a value}"; shift 2 ;;
    -h|--help) sed -n '2,20p' "$0"; exit 0 ;;
    *) die "unknown argument: $1" ;;
  esac
done

[ -n "$tag" ] || die "--tag is required"
[ -n "$dir" ] || die "--dir is required"
[ -d "$dir" ] || die "no such directory: $dir"

token="${GITCODE_TOKEN:-}"
if [ -z "$token" ]; then
  say "GITCODE_TOKEN is empty — skipping the GitCode mirror"
  exit 0
fi

files=()
for f in "$dir"/*; do
  [ -f "$f" ] || continue
  files+=("$f")
done
[ "${#files[@]}" -gt 0 ] || die "no files to upload in $dir"

if [ -z "$name" ]; then name="Nia $tag"; fi

HTTP_BODY=""
HTTP_CODE=""

# 请求一次 API，响应体落在 $HTTP_BODY，状态码落在 $HTTP_CODE。
api_get() { # path [query 名字 值]...
  local path="$1"; shift
  local err rc=0
  local args=(--data-urlencode "access_token=$token")
  while [ $# -ge 2 ]; do
    args+=(--data-urlencode "$1=$2")
    shift 2
  done
  HTTP_BODY="$(mktemp)"
  err="$(mktemp)"
  HTTP_CODE="$(curl -sS -o "$HTTP_BODY" -w '%{http_code}' -G "$api_base$path" \
    "${args[@]}" 2>"$err")" || rc=$?
  [ "$rc" -eq 0 ] || { cat "$err" >&2; die "GET $path failed (curl exit $rc)"; }
}

api_post() { # path json-body
  local path="$1" json="$2"
  HTTP_BODY="$(mktemp)"
  HTTP_CODE="$(curl -sS -o "$HTTP_BODY" -w '%{http_code}' -X POST \
    "$api_base$path?access_token=$token" \
    -H 'Content-Type: application/json' --data-binary "$json")" \
    || die "POST $path failed (curl error)"
}

json_error() {
  jq -r '.error_message // .message // .error_msg // empty' "$HTTP_BODY" 2>/dev/null | head -1
}

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | cut -d' ' -f1
  else
    shasum -a 256 "$1" | cut -d' ' -f1
  fi
}

say "GitCode: $repo @ ${tag}（$(( ${#files[@]} )) 个附件）"

# 1) 这个 tag 在 GitCode 上存在吗？GitCode 的仓库是 GitHub 的镜像，镜像同步有
#    延迟：新 tag 刚推上去时这边可能还没有。等着比报错好——同步通常几分钟。
#    用 API 查（带 token），不 git ls-remote：镜像可能是私有的，匿名读不到。
tag_present() {
  local page=1 count
  while :; do
    api_get "/repos/$repo/tags" "per_page" "100" "page" "$page"
    # GitCode 的读接口不总是回 200：tags 列表实测是 201 Created（Gitee 系 API
    # 的老规矩）。所以「成功」= 2xx，别只认 200——不然第一步就 die，release
    # 根本没建出来，还以为镜像同步失败。
    case "$HTTP_CODE" in
      2??) ;;
      401|403) die "GitCode refused the token ($HTTP_CODE): $(json_error)" ;;
      *) die "listing GitCode's tags failed ($HTTP_CODE): $(json_error)" ;;
    esac
    if jq -e --arg t "$tag" 'any(.[]; .name == $t)' "$HTTP_BODY" >/dev/null 2>&1; then
      return 0
    fi
    count="$(jq 'length' "$HTTP_BODY" 2>/dev/null || echo 0)"
    # 别写成 `[ "$count" -lt 100 ] && return 1`：条件为假时整行退出码是非零，
    # set -e 之下会静默把脚本掐掉（标签攒到 100 个时才踩到）。
    if [ "$count" -lt 100 ]; then
      return 1
    fi
    page=$((page + 1))
  done
}

target=""
if ! tag_present; then
  if [ "$wait_tag" -gt 0 ]; then
    say "GitCode: the mirror hasn't got ${tag} yet — waiting up to ${wait_tag}s"
    waited=0
    while [ "$waited" -lt "$wait_tag" ]; do
      sleep 15
      waited=$((waited + 15))
      if tag_present; then break; fi
    done
  fi
  if ! tag_present; then
    if [ -n "$commit" ]; then
      # 镜像还没同步到新 tag，但 GitCode 建 release 时可以顺带把 tag 建在
      # 那个 commit 上——前提是那个 commit 已经在镜像里。建不成的话，创建
      # release 的那一步会给出原因。
      say "GitCode: no ${tag} yet — the release will carry the commit itself"
      target="$commit"
    else
      die "GitCode has no tag ${tag} — the mirror hasn't caught up with GitHub yet.
  Wait for the mirror to sync (or push the tag to GitCode yourself), then re-run
  this job: https://gitcode.com/${repo}.git"
    fi
  fi
fi

# 2) release 已经在了吗？在了就不重建（GitCode 的 release 不能替换）。
api_get "/repos/$repo/releases/tags/$tag"
case "$HTTP_CODE" in
  404)
    payload="$(jq -n \
      --arg tag "$tag" \
      --arg name "$name" \
      --arg body "$body" \
      --arg commit "$target" \
      '{tag_name: $tag, name: $name, body: $body, release_status: "latest"}
       + (if $commit == "" then {} else {target_commitish: $commit} end)')"
    api_post "/repos/$repo/releases" "$payload"
    case "$HTTP_CODE" in
      2??) ;;
      *) die "creating the GitCode release failed ($HTTP_CODE): $(json_error)" ;;
    esac
    say "created the GitCode release for ${tag}"
    ;;
  2??)
    say "the GitCode release for ${tag} already exists — reusing it"
    ;;
  401|403)
    die "GitCode refused the token ($HTTP_CODE): $(json_error)"
    ;;
  *)
    die "looking up the GitCode release failed ($HTTP_CODE): $(json_error)"
    ;;
esac

# 3) 已经在 release 里的附件名——重跑时跳过它们。
api_get "/repos/$repo/releases/tags/$tag"
existing="$(jq -r '.assets[]?.name' "$HTTP_BODY" 2>/dev/null || true)"

uploaded=0
skipped=0
for file in "${files[@]}"; do
  base="$(basename "$file")"
  if printf '%s\n' "$existing" | grep -Fxq "$base"; then
    say "  = ${base}（已在 GitCode 上，跳过）"
    skipped=$((skipped + 1))
    continue
  fi
  api_get "/repos/$repo/releases/$tag/upload_url" "file_name" "$base"
  case "$HTTP_CODE" in
    2??) ;;
    *) die "asking for the upload URL of $base failed ($HTTP_CODE): $(json_error)" ;;
  esac
  url="$(jq -r '.url' "$HTTP_BODY")"
  [ -n "$url" ] && [ "$url" != "null" ] || die "no upload URL for $base"

  # 上传地址是对象存储的直传地址，附带的请求头是它要的那几个（x-obs-* 等）。
  headers=()
  while IFS= read -r h; do headers+=(-H "$h"); done < <(
    jq -r '.headers // {} | to_entries[] | "\(.key): \(.value)"' "$HTTP_BODY")
  if [ -n "${GITCODE_TRACE:-}" ]; then set -x; fi
  code="$(curl -sS -o /dev/null -w '%{http_code}' -X PUT "${headers[@]}" \
    --upload-file "$file" "$url")" || die "uploading $base failed (curl error)"
  [ "$code" = "200" ] || [ "$code" = "201" ] || [ "$code" = "204" ] \
    || die "uploading $base failed ($code)"
  say "  + $base"
  uploaded=$((uploaded + 1))
done

# 4) 复核：附件都在、大小一致、校验和一致。传一半的 release 比没有更糟。
api_get "/repos/$repo/releases/tags/$tag"
case "$HTTP_CODE" in
  2??) ;;
  *) die "re-reading the GitCode release failed ($HTTP_CODE)" ;;
esac
for file in "${files[@]}"; do
  base="$(basename "$file")"
  want_size="$(wc -c <"$file" | tr -d ' ')"
  want_sha="$(sha256_of "$file")"
  row="$(jq -r --arg n "$base" '.assets[]? | select(.name == $n)' "$HTTP_BODY")"
  [ -n "$row" ] || die "$base is missing from the GitCode release"
  got_size="$(printf '%s' "$row" | jq -r '.size // 0')"
  # pipefail 下 grep 没匹配到就返回 1，会让整条命令替换失败——set -e 之下
  # 脚本会静默退出（退出码 1，什么都不说）。GitCode 的附件不一定带 digest，
  # 所以这里把「没校验和」当成正常情况。
  got_sha="$(printf '%s' "$row" | jq -r '.digest // ""' | grep -oE '[0-9a-f]{64}' | head -1 || true)"
  # GitCode 的附件列表不一定带 size；没有这个字段时拿 0 当大小会误判成
  # 「传坏了」，把一次成功的同步报成失败。字段在才比大小。
  if [ "$got_size" != "0" ] && [ "$got_size" != "$want_size" ]; then
    die "$base is $got_size bytes on GitCode, $want_size here"
  fi
  if [ -n "$got_sha" ] && [ "$got_sha" != "$want_sha" ]; then
    die "$base has a different SHA-256 on GitCode — the upload was corrupted"
  fi
done

say "GitCode: $uploaded 个新附件、$skipped 个已存在；$tag 的 release 已同步"
say "https://gitcode.com/$repo/releases/tag/$tag"
