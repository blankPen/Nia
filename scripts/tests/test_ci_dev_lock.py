"""scripts/target-lock.py 与 scripts/dev.sh 的 cargo target 锁：并发时排队等待而不是直接失败。"""

import fcntl
import os
import pathlib
import subprocess
import sys
import tempfile
import time
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
LOCKER = str(ROOT / "scripts" / "target-lock.py")
DEV_SH = str(ROOT / "scripts" / "dev.sh")


class TargetLockTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.dir = pathlib.Path(self.tmp.name)
        self.lock = str(self.dir / "target" / ".nia-cargo.lock")
        os.makedirs(os.path.dirname(self.lock), exist_ok=True)
        self._held = None

    def tearDown(self):
        if self._held is not None:
            fcntl.flock(self._held, fcntl.LOCK_UN)
            os.close(self._held)
        self.tmp.cleanup()

    def hold_lock(self):
        fd = os.open(self.lock, os.O_RDWR | os.O_CREAT, 0o644)
        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        os.write(fd, b"pid=999 cwd=/fake holder=test\n")
        self._held = fd

    def release_lock(self):
        fcntl.flock(self._held, fcntl.LOCK_UN)
        os.close(self._held)
        self._held = None

    def locker(self, *cmd, extra=(), stderr_path=None, stdout=subprocess.DEVNULL):
        args = [sys.executable, LOCKER, "--lock", self.lock, "--poll", "0.05",
                "--heartbeat", "0.1", *extra, "--", *cmd]
        stderr = open(stderr_path, "wb") if stderr_path else subprocess.DEVNULL
        try:
            return subprocess.Popen(args, stderr=stderr, stdout=stdout)
        finally:
            if stderr_path:
                stderr.close()

    def test_waits_for_holder_then_runs(self):
        self.hold_lock()
        marker = self.dir / "ran"
        err = self.dir / "err.log"
        proc = self.locker("sh", "-c", f"echo ran > {marker}", stderr_path=str(err))
        time.sleep(0.4)
        self.assertIsNone(proc.poll(), "锁被占用时不应该直接退出")
        self.assertFalse(marker.exists(), "没拿到锁之前不应该执行命令")
        self.release_lock()
        self.assertEqual(proc.wait(timeout=10), 0)
        self.assertEqual(marker.read_text().strip(), "ran")
        text = err.read_text(errors="replace")
        self.assertIn("排队等待锁", text)
        self.assertIn("已拿到锁", text)
        self.assertIn("holder=test", text, "等待提示里应带出持有者信息")

    def test_serializes_two_concurrent_jobs(self):
        events = self.dir / "events.log"
        worker = self.dir / "worker.py"
        worker.write_text(
            "import sys, time\n"
            "out = sys.argv[1]\n"
            "with open(out, 'a') as f:\n"
            "    f.write('start %.6f\\n' % time.time()); f.flush()\n"
            "    time.sleep(0.35)\n"
            "    f.write('end %.6f\\n' % time.time()); f.flush()\n"
        )
        start = time.monotonic()
        a = self.locker(sys.executable, str(worker), str(events))
        b = self.locker(sys.executable, str(worker), str(events))
        self.assertEqual(a.wait(timeout=15), 0)
        self.assertEqual(b.wait(timeout=15), 0)
        elapsed = time.monotonic() - start
        self.assertGreaterEqual(elapsed, 0.55, "两段工作应该串行，而不是同时跑")

        stamps = []
        for line in events.read_text().splitlines():
            kind, when = line.split()
            stamps.append((kind, float(when)))
        self.assertEqual([k for k, _ in stamps], ["start", "end", "start", "end"])
        # 第一段结束之后第二段才开始（允许极小的时钟误差）
        self.assertLessEqual(stamps[1][1], stamps[2][1] + 0.01)

    def test_timeout_returns_124_without_running(self):
        self.hold_lock()
        marker = self.dir / "never"
        proc = self.locker("sh", "-c", f"touch {marker}", extra=("--timeout", "0.25"))
        self.assertEqual(proc.wait(timeout=10), 124)
        self.assertFalse(marker.exists())

    def test_propagates_exit_code_and_releases_lock(self):
        self.assertEqual(self.locker("sh", "-c", "exit 7").wait(timeout=10), 7)
        # 上一个进程退出后锁应自动释放，下一次立刻能跑
        proc = self.locker("sh", "-c", "exit 0")
        self.assertEqual(proc.wait(timeout=10), 0)

    def test_dev_sh_queues_on_same_target(self):
        """dev.sh test 在同一 target 被占用时等着，释放后跑完并返回 0。"""
        fakebin = self.dir / "bin"
        fakebin.mkdir()
        cargo_log = self.dir / "cargo.log"
        fake_cargo = fakebin / "cargo"
        fake_cargo.write_text(
            "#!/bin/sh\n"
            'echo "cargo $*" >> "$FAKE_CARGO_LOG"\n'
            "exit 0\n"
        )
        fake_cargo.chmod(0o755)
        target_dir = self.dir / "target"
        self.lock = str(target_dir / ".nia-cargo.lock")
        os.makedirs(target_dir, exist_ok=True)
        self.hold_lock()

        env = dict(os.environ)
        env.pop("NIA_CARGO_LOCK_FILE", None)
        env["PATH"] = f"{fakebin}:{env.get('PATH', '')}"
        env["NIA_DEV_NO_NEXTEST"] = "1"
        env["NIA_EXTERNAL_TARGET"] = "0"
        env["CARGO_TARGET_DIR"] = str(target_dir)
        # 隔离掉本机可能存在的 huacnlee cargo fork 布局，按普通 cargo 的 target 锁走
        env["CARGO_HOME"] = str(self.dir / "cargo-home")
        env["FAKE_CARGO_LOG"] = str(cargo_log)
        env["NIA_CARGO_LOCK_TIMEOUT"] = "0"

        proc = subprocess.Popen(
            ["bash", DEV_SH, "test", "nia-dummy"],
            cwd=str(ROOT), env=env,
            stdout=subprocess.DEVNULL, stderr=subprocess.PIPE,
        )
        time.sleep(0.5)
        self.assertIsNone(proc.poll(), "dev.sh test 撞锁时不应该直接失败退出")
        self.assertFalse(cargo_log.exists(), "没拿到锁之前不应该启动 cargo")
        self.release_lock()
        _, err = proc.communicate(timeout=15)
        self.assertEqual(proc.returncode, 0, err.decode(errors="replace"))
        text = cargo_log.read_text()
        self.assertIn("test --locked -p nia-dummy --lib", text)
        self.assertIn("排队等待锁", err.decode(errors="replace"))

    def test_fork_layout_uses_shared_lock(self):
        """huacnlee cargo fork 忽略 CARGO_TARGET_DIR：锁要落在共享 targets 下。"""
        cargo_home = self.dir / "fork-home"
        (cargo_home / "targets" / "shared-deps").mkdir(parents=True)

        def lock_file(target_dir):
            script = (
                f'. "{ROOT}/scripts/shared-target.sh"; '
                f'CARGO_TARGET_DIR="{target_dir}" nia_target_lock_file'
            )
            env = dict(os.environ)
            env["CARGO_HOME"] = str(cargo_home)
            env.pop("NIA_CARGO_LOCK_FILE", None)
            return subprocess.run(
                ["bash", "-c", script], cwd=str(ROOT), env=env,
                capture_output=True, text=True, check=True,
            ).stdout.strip()

        one = lock_file(self.dir / "worktree-one")
        two = lock_file(self.dir / "worktree-two")
        self.assertEqual(one, two, "不同 worktree 的 target 不同，但 fork 下实际共用同一构建目录")
        self.assertTrue(one.startswith(str(cargo_home / "targets" / ".nia-cargo-lock-")),
                        one)


if __name__ == "__main__":
    unittest.main()
