#!/usr/bin/env python3
"""所有 Nia 工单都完成合并后，自动发布一个新版本（一次性定时巡检）。

由 launchd 每小时跑一次（见 `~/.nia/auto-release/` 的安装说明）：

1. 读本机 Nia Bot 的工单库（`~/.nia/workspace/bots.sqlite3`）：只要 Nia 还有
   未完成（todo / running / waiting）且未归档的工单，或这些未完成工单对应的
   PR 还没合并，就记一笔 last-check.json 然后跳过，不发版本。
2. 全部清空后，在巡检专用的仓库检出（默认 `~/.nia/auto-release/repo`，主分
   支的完整副本；必须是内置盘上的路径，launchd 起的进程读写扩展盘会被系统
   的卷访问授权拦住）上按既有发布流程（`scripts/release.sh --suggest` →
   `scripts/release.sh <版本>` → `git commit -am "Nia: 版本升到 X"` →
   `git tag` → `git push origin main tag`）发一次新版本；发布说明与产物由
   release.yml 随 tag 自动生成。
3. 发布成功后写报告（report.md / done.json）、发系统通知、卸掉 launchd 任务；
   之后即使被再次触发，看到 done.json 也什么都不做。

安全约束：只要能读到未完成工单或未合并 PR 就绝不发布；读不到状态（数据库 /
gh 出错）也按「跳过」处理；主检出脏、分叉，或期间有人已经发过新版本（最新 tag
不再是基线 tag）时不发布，发通知留给人工。

用法：
  auto-release-after-tickets.py            # 定时任务入口（launchd 调用）
  auto-release-after-tickets.py --check    # 只看判定结果（不发布、不写状态）

可用环境变量覆盖（默认值见 CFG）：
  NIA_RELEASE_REPO / NIA_BOTS_DB / NIA_AUTO_RELEASE_STATE / NIA_GH_REPO /
  NIA_BOT_NAME / NIA_BASELINE_TAG / NIA_LAUNCHD_PLIST
"""

import argparse
import fcntl
import json
import os
import re
import sqlite3
import subprocess
import sys
import time
from datetime import datetime
from pathlib import Path

HOME = Path(os.environ.get("HOME") or os.path.expanduser("~"))
REPO = Path(os.environ.get("NIA_RELEASE_REPO", str(HOME / ".nia/auto-release/repo")))
DB = Path(os.environ.get("NIA_BOTS_DB", str(HOME / ".nia/workspace/bots.sqlite3")))
STATE = Path(os.environ.get("NIA_AUTO_RELEASE_STATE", str(HOME / ".nia/auto-release")))
GH_REPO = os.environ.get("NIA_GH_REPO", "blankPen/Nia")
BOT_NAME = os.environ.get("NIA_BOT_NAME", "Nia")
# 建档时的最新 tag：之后如果最新 tag 不再是它，说明已经有人发过新版本。
BASELINE_TAG = os.environ.get("NIA_BASELINE_TAG", "v4.6.1")
LABEL = os.environ.get("NIA_AUTO_RELEASE_LABEL", "com.nia.auto-release-after-tickets")
PLIST = Path(
    os.environ.get(
        "NIA_LAUNCHD_PLIST",
        str(HOME / "Library/LaunchAgents" / (LABEL + ".plist")),
    )
)

UNFINISHED = ("todo", "running", "waiting")
VERSION_RE = re.compile(r"^\d+\.\d+\.\d+$")
VERSION_COMMIT_RE = re.compile(r"^Nia: 版本升到 (\d+\.\d+\.\d+)$")
# release.sh 只会改这些文件（版本号三处 + 两个 Cargo.lock + relay lock）。
RELEASE_FILES = {
    "Cargo.toml",
    "Cargo.lock",
    "relay/package.json",
    "relay/package-lock.json",
    "apps/zgx/Cargo.lock",
}


class NeedHuman(Exception):
    """需要人处理的卡点：本轮不发布，通知后保留定时任务等下一轮/人工。"""


def child_env():
    env = os.environ.copy()
    path = env.get("PATH", "")
    parts = [
        "/opt/homebrew/bin",
        str(HOME / ".cargo/bin"),
        "/usr/local/bin",
        "/usr/bin",
        "/bin",
        "/usr/sbin",
        "/sbin",
    ]
    env["PATH"] = ":".join(parts + ([path] if path else []))
    env["HOME"] = str(HOME)
    return env


def run(cmd, cwd=None, check=True, timeout=600):
    proc = subprocess.run(
        [str(c) for c in cmd],
        cwd=str(cwd) if cwd else None,
        env=child_env(),
        text=True,
        capture_output=True,
        timeout=timeout,
    )
    if check and proc.returncode != 0:
        detail = (proc.stderr or proc.stdout or "").strip()
        raise RuntimeError(
            "`{}` 失败（退出码 {}）：{}".format(" ".join(str(c) for c in cmd[:6]), proc.returncode, detail[-800:])
        )
    return proc


def git(*args, check=True, timeout=600):
    return run(["git", "-C", REPO, *args], check=check, timeout=timeout)


def log(message):
    stamp = datetime.now().strftime("%Y-%m-%d %H:%M:%S")
    line = "[{}] {}".format(stamp, message)
    print(line, flush=True)
    try:
        STATE.mkdir(parents=True, exist_ok=True)
        with open(STATE / "run.log", "a", encoding="utf-8") as fh:
            fh.write(line + "\n")
    except OSError:
        pass


def notify(title, message):
    """macOS 系统通知；定时任务跑在用户 GUI 会话里，能弹出来。"""

    def esc(text):
        return text.replace("\\", "\\\\").replace('"', '\\"')

    if os.environ.get("NIA_AUTO_RELEASE_SILENT") == "1":
        return
    script = 'display notification "{}" with title "{}" sound name "Glass"'.format(
        esc(message), esc(title)
    )
    try:
        subprocess.run(
            ["/usr/bin/osascript", "-e", script],
            env=child_env(),
            capture_output=True,
            timeout=20,
        )
    except Exception:
        pass


def write_json(path, payload):
    STATE.mkdir(parents=True, exist_ok=True)
    tmp = path.with_suffix(path.suffix + ".tmp")
    with open(tmp, "w", encoding="utf-8") as fh:
        json.dump(payload, fh, ensure_ascii=False, indent=2, sort_keys=True)
        fh.write("\n")
    tmp.replace(path)


def now_iso():
    return datetime.now().astimezone().isoformat(timespec="seconds")


def read_tickets():
    """读 Nia Bot 的全部工单；只读打开，不碰引擎的写锁。"""
    uri = "file:{}?mode=ro".format(DB)
    con = sqlite3.connect(uri, uri=True, timeout=10)
    try:
        rows = con.execute(
            "SELECT t.id, t.number, t.status, t.archived, t.result, t.title "
            "FROM tickets t JOIN bots b ON b.id = t.bot_id WHERE b.name = ?",
            (BOT_NAME,),
        ).fetchall()
    finally:
        con.close()
    return rows


def open_prs():
    proc = run(
        [
            "gh",
            "pr",
            "list",
            "--repo",
            GH_REPO,
            "--state",
            "open",
            "--limit",
            "500",
            "--json",
            "number,headRefName,url,title,isDraft",
        ]
    )
    return json.loads(proc.stdout or "[]")


def evaluate_gate():
    """返回判定：阻塞工单、阻塞 PR、可忽略的陈旧 PR。"""
    rows = read_tickets()
    unfinished = [r for r in rows if r[2] in UNFINISHED]
    # 未归档、仍未完成的工单阻塞发布。
    blocking_tickets = [
        {"id": r[0], "status": r[2], "title": r[5] or ""} for r in unfinished if not r[3]
    ]
    unfinished_ids = [r[0] for r in unfinished]
    # 未完成工单（含已归档但状态还没收口的，例如 PR 已合并只等登记的）引用的 PR。
    referenced_prs = set()
    for r in unfinished:
        for match in re.finditer(r"/pull/(\d+)", r[4] or ""):
            referenced_prs.add(int(match.group(1)))

    blocking_prs, ignored_prs = [], []
    for pr in open_prs():
        branch = pr.get("headRefName") or ""
        hit = [
            tid
            for tid in unfinished_ids
            if re.match(r"^nia/{}(?:-|$)".format(re.escape(tid)), branch, re.I)
        ]
        if hit or int(pr.get("number", 0)) in referenced_prs:
            blocking_prs.append(
                {
                    "number": pr.get("number"),
                    "branch": branch,
                    "title": pr.get("title", ""),
                    "tickets": hit,
                }
            )
        else:
            ignored_prs.append(
                {
                    "number": pr.get("number"),
                    "branch": branch,
                    "title": pr.get("title", ""),
                }
            )
    return {
        "blocking_tickets": blocking_tickets,
        "blocking_prs": blocking_prs,
        "ignored_open_prs": ignored_prs,
        "unfinished_total": len(unfinished),
    }


def latest_release_tag():
    out = git("tag", "--merged", "origin/main", "--list", "v*", "--sort=-v:refname").stdout
    tags = [t for t in out.split() if VERSION_RE.match(t.lstrip("v"))]
    return tags[0] if tags else ""


def app_version():
    text = (REPO / "Cargo.toml").read_text(encoding="utf-8")
    match = re.search(r'^version\s*=\s*"([^"]+)"', text, re.M)
    if not match:
        raise RuntimeError("Cargo.toml 里找不到 workspace 版本")
    return match.group(1)


def suggested_version():
    proc = run(["bash", REPO / "scripts/release.sh", "--suggest"])
    match = re.search(r"建议下个版本：(\d+\.\d+\.\d+)", proc.stdout)
    if not match:
        raise RuntimeError("release.sh --suggest 的输出里没有建议版本")
    return match.group(1)


def write_report(markdown):
    STATE.mkdir(parents=True, exist_ok=True)
    (STATE / "report.md").write_text(markdown, encoding="utf-8")


def finish_done(version, prev_tag, reason="released"):
    tag = "v" + version
    commit = git("rev-parse", tag + "^{commit}", check=False).stdout.strip()
    commits = git("log", "--oneline", "{}..{}".format(prev_tag, tag), check=False).stdout.strip()
    run_url = ""
    try:
        proc = run(
            [
                "gh",
                "run",
                "list",
                "--repo",
                GH_REPO,
                "--workflow",
                "release.yml",
                "--branch",
                tag,
                "--limit",
                "1",
                "--json",
                "url,status",
            ],
            check=False,
            timeout=60,
        )
        runs = json.loads(proc.stdout or "[]")
        if runs:
            run_url = runs[0].get("url", "")
    except Exception:
        pass
    release_url = "https://github.com/{}/releases/tag/{}".format(GH_REPO, tag)
    actions_url = "https://github.com/{}/actions/workflows/release.yml".format(GH_REPO)
    if reason == "released":
        lines = [
            "# Nia 自动发布报告",
            "",
            "- 时间：{}".format(now_iso()),
            "- 版本：{}（上一个 tag：{}）".format(version, prev_tag),
            "- 提交：{}".format(commit or "（见 tag）"),
            "- Tag：{} 已推送到 origin".format(tag),
            "- GitHub Release：{}（release.yml 自动生成发布说明与产物）".format(release_url),
            "- Actions：{}".format(run_url or actions_url),
            "- 定时任务：已停用（{}）".format(LABEL),
            "",
            "## 本次发布包含的提交",
            "",
            "```",
            commits or "（未取到提交列表）",
            "```",
            "",
        ]
        report = "\n".join(lines)
        write_report(report)
        write_json(
            STATE / "done.json",
            {
                "reason": reason,
                "version": version,
                "tag": tag,
                "commit": commit,
                "previousTag": prev_tag,
                "releaseUrl": release_url,
                "workflowRun": run_url,
                "finishedAt": now_iso(),
            },
        )
        log("已发布 {}：tag {} 已推送，报告写入 {}/report.md".format(version, tag, STATE))
        notify(
            "Nia 自动发布",
            "已发布 {}：tag 已推送，GitHub Release 正在构建。巡检任务已停用。".format(tag),
        )
        uninstall_job()
        return
    # reason != released：没发版本就收口（例如期间已有别人发的新版本）。
    write_report(
        "\n".join(
            [
                "# Nia 自动发布巡检：停止，不发布",
                "",
                "- 时间：{}".format(now_iso()),
                "- 原因：{}".format(reason),
                "- 当前 origin/main 最新 tag：v{}（建档时基线：{}）".format(version, BASELINE_TAG),
                "- 定时任务：已停用（{}）".format(LABEL),
                "",
                "若还需要在工单清空后再发一版，请人工执行仓库的发布流程。",
                "",
            ]
        )
    )
    write_json(
        STATE / "done.json",
        {"reason": reason, "latestTag": version, "finishedAt": now_iso()},
    )
    log("停止巡检（{}），未发布".format(reason))
    notify(
        "Nia 自动发布",
        "{}；未重复发布，巡检任务已停用。".format(reason),
    )
    uninstall_job()


def uninstall_job():
    """卸掉 launchd 任务：删 plist 并 bootout，之后不会再被触发。"""
    try:
        if PLIST.exists():
            PLIST.unlink()
            log("已删除 {}".format(PLIST))
    except OSError as error:
        log("删除 plist 失败：{}".format(error))
    try:
        subprocess.run(
            ["launchctl", "bootout", "gui/{}/{}".format(os.getuid(), LABEL)],
            env=child_env(),
            capture_output=True,
            timeout=20,
        )
    except Exception:
        pass


def rollback_local_release(version):
    """还没推上去的本地版本提交/标签撤掉，让主检出回到 origin/main。"""
    git("tag", "-d", "v" + version, check=False)
    git("reset", "--hard", "origin/main", check=False)


def cleanup_partial_bump():
    git("checkout", "--", ".", check=False)


def do_release():
    """闸门已清空：在主检出上按既有发布流程发一次新版本。返回 (version, prev_tag)。"""
    git("fetch", "origin", "main", "--tags")
    latest = latest_release_tag()
    if not latest:
        raise NeedHuman("origin/main 上找不到版本 tag，无法确定基线")
    origin_head = git("rev-parse", "origin/main").stdout.strip()
    origin_subject = git("log", "-1", "--format=%s", "origin/main").stdout.strip()

    if latest != BASELINE_TAG:
        # 最新 tag 变了：要么本次任务上一轮已把 main+tag 都推上去但没来得及写 done，
        # 要么期间有人/别处已经发过新版本。两种情况都不再重复发布。
        if VERSION_COMMIT_RE.match(origin_subject) and latest.lstrip("v") in origin_subject:
            log("检测到上一轮已推送 {}，补写报告并收口".format(latest))
            finish_done(latest.lstrip("v"), BASELINE_TAG, reason="released")
            return None
        log("最新 tag 已不是基线 {}，而是 {}：期间已有新版本发布，不再重复发布".format(BASELINE_TAG, latest))
        finish_done(latest.lstrip("v"), BASELINE_TAG, reason="已存在更新版本 {}".format(latest))
        return None

    # 主检出必须在 main 上、干净，并且能快进到 origin/main。
    dirty = git("status", "--porcelain", "--untracked-files=no").stdout.strip()
    if dirty:
        raise NeedHuman("主检出 {} 有未提交改动，无法自动发布：{}".format(REPO, dirty.splitlines()[0]))
    branch = git("branch", "--show-current").stdout.strip()
    if branch != "main":
        raise NeedHuman("主检出 {} 当前不在 main（在 {}），无法自动发布".format(REPO, branch))
    head = git("rev-parse", "HEAD").stdout.strip()
    if head != origin_head:
        ancestor = git("merge-base", "--is-ancestor", head, origin_head, check=False)
        if ancestor.returncode == 0:
            git("merge", "--ff-only", "origin/main")
        else:
            subject = git("log", "-1", "--format=%s", "HEAD").stdout.strip()
            parent = git("rev-parse", "HEAD^", check=False).stdout.strip()
            match = VERSION_COMMIT_RE.match(subject)
            if match and parent == origin_head:
                log("撤掉上一轮未推送的本地版本提交 {}".format(subject))
                rollback_local_release(match.group(1))
            else:
                raise NeedHuman(
                    "主检出 {} 有未推送的本地提交（{}），与 origin/main 分叉，无法自动发布".format(
                        REPO, subject
                    )
                )

    # 上次可能在推送 main 成功、推 tag 前中断：main 已是新版本号但没有 tag，补推 tag。
    current = app_version()
    if current != latest.lstrip("v"):
        subject = git("log", "-1", "--format=%s", "HEAD").stdout.strip()
        if VERSION_COMMIT_RE.match(subject) and current in subject:
            tag = "v" + current
            git("tag", "-a", tag, "-m", tag)
            git("push", "origin", tag)
            log("补推上次中断留下的 tag {}".format(tag))
            finish_done(current, latest, reason="released")
            return None
        raise NeedHuman(
            "主检出 Cargo.toml 版本 {} 与最新 tag {} 不一致，无法自动发布".format(current, latest)
        )

    version = suggested_version()
    if not VERSION_RE.match(version) or version == current:
        raise NeedHuman("release.sh --suggest 给出的版本 {} 不可用（当前 {}）".format(version, current))
    log("闸门清空：当前 {}，按 release.sh --suggest 建议发布 {}".format(current, version))

    # 改版本号。任何一步失败都不留下半截改动。
    try:
        run(["bash", REPO / "scripts/release.sh", version], timeout=900)
        # 不要 strip 整段输出：porcelain 第一行的前导空格是状态列的一部分。
        status = git("status", "--porcelain", "--untracked-files=no").stdout
        changed = set()
        for line in status.splitlines():
            if line.strip():
                changed.add(line[3:].strip())
        unexpected = changed - RELEASE_FILES
        if unexpected or "Cargo.toml" not in changed:
            raise RuntimeError(
                "release.sh 改动超出预期：{}".format(", ".join(sorted(changed)))
            )
    except Exception:
        cleanup_partial_bump()
        raise

    git("commit", "-am", "Nia: 版本升到 {}".format(version))
    git("tag", "-a", "v" + version, "-m", "v" + version)
    push = git("push", "origin", "main", check=False)
    if push.returncode != 0:
        # origin/main 可能刚好被别的提交推进：rebase 到最新再推一次。
        rebase = git("pull", "--rebase", "origin", "main", check=False)
        push = git("push", "origin", "main", check=False) if rebase.returncode == 0 else push
    if push.returncode != 0:
        rollback_local_release(version)
        raise RuntimeError(
            "推送 main 失败，已撤回本地版本提交：{}".format((push.stderr or push.stdout).strip()[-400:])
        )
    push_tag = git("push", "origin", "v" + version, check=False)
    if push_tag.returncode != 0:
        raise RuntimeError(
            "main 已推送 {}，但推 tag 失败（下一轮会补推）：{}".format(
                version, (push_tag.stderr or push_tag.stdout).strip()[-400:]
            )
        )
    finish_done(version, latest, reason="released")
    return version, latest


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument(
        "--check", action="store_true", help="只打印判定结果，不发布、不写状态文件"
    )
    args = parser.parse_args()

    # 从内置盘的目录起跑：launchd 子进程的工作目录若在扩展盘上，读 cwd 会被系统
    # 的卷访问授权拦住；对仓库用显式的 -C / 绝对路径访问。
    os.chdir(str(HOME))

    if args.check:
        # 干跑不碰状态目录。
        lock_fh = open(os.devnull, "w")
    else:
        STATE.mkdir(parents=True, exist_ok=True)
        lock_fh = open(STATE / "lock", "w")
    try:
        fcntl.flock(lock_fh, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except OSError:
        if args.check:
            print("另一个巡检正在运行")
            return 0
        log("上一轮巡检还没结束，跳过本次")
        return 0

    if not args.check and (STATE / "done.json").exists():
        return 0

    if args.check:
        gate = evaluate_gate()
        print(json.dumps(gate, ensure_ascii=False, indent=2))
        if gate["blocking_tickets"] or gate["blocking_prs"]:
            print("判定：跳过本次（还有未完成工单或未合并 PR）")
            return 0
        try:
            print("判定：可以发布；按 --suggest 将是 v{}".format(suggested_version()))
        except Exception as error:
            print("判定：可以发布，但读建议版本失败：{}".format(error))
        return 0

    try:
        gate = evaluate_gate()
    except Exception as error:
        # 读不到状态就当闸门没清：宁可跳过，不误发。
        write_json(
            STATE / "last-check.json",
            {"checkedAt": now_iso(), "decision": "skip", "reason": "读取状态失败：{}".format(error)},
        )
        log("读取工单/PR 状态失败，跳过本次：{}".format(error))
        return 0

    if gate["blocking_tickets"] or gate["blocking_prs"]:
        write_json(
            STATE / "last-check.json",
            {
                "checkedAt": now_iso(),
                "decision": "skip",
                "reason": "还有未完成工单或未合并 PR",
                **gate,
            },
        )
        log(
            "跳过本次：阻塞工单 {} 个（{}），阻塞 PR {} 个（{}）".format(
                len(gate["blocking_tickets"]),
                ", ".join(t["id"] + ":" + t["status"] for t in gate["blocking_tickets"]) or "无",
                len(gate["blocking_prs"]),
                ", ".join("#{} {}".format(p["number"], p["branch"]) for p in gate["blocking_prs"]) or "无",
            )
        )
        return 0

    write_json(
        STATE / "last-check.json",
        {"checkedAt": now_iso(), "decision": "clear", **gate},
    )
    log("闸门清空：没有未完成工单，也没有未合并 PR，开始发布")
    try:
        do_release()
    except NeedHuman as error:
        log("需要人处理：{}".format(error))
        notify("Nia 自动发布需要人处理", str(error)[:180])
        return 1
    except Exception as error:
        log("发布失败：{}".format(error))
        notify("Nia 自动发布失败", str(error)[:180])
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())