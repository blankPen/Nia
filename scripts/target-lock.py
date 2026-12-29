#!/usr/bin/env python3
"""在排他文件锁下执行命令：多个 worker 共用同一个 cargo target 时先排队、等锁、再跑。

为什么不用 cargo 自己的 build 锁：cargo 发现同一 target 被占用时会打印
`Blocking waiting for file lock on build directory` 然后一直挂着，worker 侧的
命令超时/被中断后直接判失败，于是「测试没跑成 → 不敢提交」。这里在启动 cargo
之前就对 <target>/.nia-cargo.lock（不同 cargo 自己的锁文件）排队：

  * 拿不到锁就轮询重试，不直接退出；
  * 等待期间首次和每隔 --heartbeat 秒往 stderr 打一行带持有者信息的提示，
    让调用方看到它在排队而不是卡死；
  * 拿到锁后把持有者（pid / cwd / 时间）写进锁文件，带着锁 fd 跨 exec 保留，
    cargo 及其子进程退出时由内核自动释放（进程被杀也不会留下死锁）；
  * --timeout=0 表示一直等；>0 则超时以 124 退出（命令不执行）。

用法：
  scripts/target-lock.py --lock <path> [--timeout 秒] [--poll 秒] [--heartbeat 秒] -- <cmd> [args...]
"""

from __future__ import annotations

import argparse
import errno
import fcntl
import os
import sys
import time


def read_holder(fd: int) -> str:
    """读出锁文件里上一个持有者留下的信息（可能为空）。"""
    try:
        os.lseek(fd, 0, os.SEEK_SET)
        return os.read(fd, 512).decode("utf-8", "replace").strip()
    except OSError:
        return ""


def main() -> int:
    parser = argparse.ArgumentParser(description="run a command under an exclusive target lock")
    parser.add_argument("--lock", required=True, help="锁文件路径")
    parser.add_argument("--timeout", type=float, default=0.0, help="等锁上限（秒）；0 表示一直等")
    parser.add_argument("--poll", type=float, default=2.0, help="抢锁重试间隔（秒）")
    parser.add_argument("--heartbeat", type=float, default=15.0, help="等待心跳间隔（秒）")
    parser.add_argument("cmd", nargs=argparse.REMAINDER, help="-- 之后是要执行的命令")
    args = parser.parse_args()

    cmd = args.cmd
    if cmd and cmd[0] == "--":
        cmd = cmd[1:]
    if not cmd:
        sys.stderr.write("target-lock: 缺少要执行的命令\n")
        return 2

    lock_path = os.path.abspath(args.lock)
    try:
        os.makedirs(os.path.dirname(lock_path), exist_ok=True)
    except OSError:
        pass
    try:
        fd = os.open(lock_path, os.O_RDWR | os.O_CREAT, 0o644)
    except OSError as exc:
        # 锁文件都建不出来（比如只读目录）时退化为直接执行，别把它变成新的失败点。
        sys.stderr.write(f"target-lock: 打不开锁文件 {lock_path}（{exc}），直接执行\n")
        return run_without_lock(cmd)

    start = time.monotonic()
    waiting_announced = False
    next_heartbeat = 0.0
    while True:
        try:
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
            break
        except OSError as exc:
            if exc.errno not in (errno.EWOULDBLOCK, errno.EAGAIN, errno.EACCES, errno.EINTR):
                raise
        now = time.monotonic()
        waited = now - start
        if args.timeout > 0 and waited >= args.timeout:
            holder = read_holder(fd)
            detail = f"（持有者: {holder}）" if holder else ""
            sys.stderr.write(
                f"target-lock: 等待锁 {lock_path} 超过 {args.timeout:g}s，放弃{detail}\n"
            )
            sys.stderr.flush()
            os.close(fd)
            return 124
        if not waiting_announced:
            holder = read_holder(fd)
            detail = f"（持有者: {holder}）" if holder else ""
            sys.stderr.write(f"target-lock: 另一个 cargo 正在使用同一 target，排队等待锁 {lock_path}{detail}\n")
            sys.stderr.flush()
            waiting_announced = True
            next_heartbeat = now + args.heartbeat
        elif now >= next_heartbeat:
            holder = read_holder(fd)
            detail = f"；持有者: {holder}" if holder else ""
            sys.stderr.write(f"target-lock: 仍在排队等锁（已等 {waited:.0f}s）{detail}\n")
            sys.stderr.flush()
            next_heartbeat = now + args.heartbeat
        sleep_for = max(0.01, args.poll)
        if args.timeout > 0:
            sleep_for = min(sleep_for, max(0.01, args.timeout - waited))
        time.sleep(sleep_for)

    waited = time.monotonic() - start
    holder = (
        f"pid={os.getpid()} cwd={os.getcwd()} "
        f"acquired={time.strftime('%Y-%m-%dT%H:%M:%S')} waited={waited:.1f}s\n"
    )
    try:
        os.ftruncate(fd, 0)
        os.lseek(fd, 0, os.SEEK_SET)
        os.write(fd, holder.encode("utf-8"))
    except OSError:
        pass
    if waiting_announced:
        sys.stderr.write(f"target-lock: 已拿到锁（等了 {waited:.1f}s），继续执行\n")
        sys.stderr.flush()

    # flock 锁绑定在打开的文件描述上；exec 后 fd 必须继承，子进程（cargo 及它
    # 拉起的 rustc/测试进程）退出后由内核释放锁。
    os.set_inheritable(fd, True)
    try:
        os.execvp(cmd[0], cmd)
    except OSError as exc:
        sys.stderr.write(f"target-lock: 无法执行 {cmd[0]}: {exc}\n")
        return 127


def run_without_lock(cmd: list[str]) -> int:
    try:
        os.execvp(cmd[0], cmd)
    except OSError as exc:
        sys.stderr.write(f"target-lock: 无法执行 {cmd[0]}: {exc}\n")
        return 127


if __name__ == "__main__":
    sys.exit(main())
