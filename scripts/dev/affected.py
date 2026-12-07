#!/usr/bin/env python3
"""scripts/dev.sh affected 的实现：按 git 工作区的改动，只 check 受影响的 crate。

为什么：裸 `cargo check --workspace --all-targets`（或 `cargo test --workspace`）
会把 33 个 crate、100+ 个测试二进制都排进编译计划，而一次改动通常只碰 1–3 个。
这里把「文件 → 最近的 Cargo.toml → 包」走一遍，然后：
  - src 下的文件：`cargo check -p <包> --lib`（src/main.rs、src/bin 用 --bins）
  - tests/<名字>.rs：`cargo check -p <包> --test <名字>`（类型检查，不链接）
  - apps/zgx、relay：只提示对应命令（它们各自是独立的 workspace / 工具链）
  - 根 Cargo.toml / Cargo.lock / rust-toolchain.toml / .cargo/config.toml：workspace 级 check
库改动合并成一次 cargo 调用。改动为空时直接退出 0。
"""

from __future__ import annotations

import json
import os
import subprocess
import sys


def run(cmd: list[str], root: str, check: bool = True) -> str:
    p = subprocess.run(cmd, cwd=root, capture_output=True, text=True)
    if check and p.returncode != 0:
        sys.stderr.write(p.stderr)
        sys.exit(p.returncode)
    return p.stdout


def changed_files(root: str) -> list[str]:
    tracked = run(
        ["git", "diff", "--name-only", "--diff-filter=ACMR", "HEAD"], root
    ).splitlines()
    untracked = run(["git", "ls-files", "--others", "--exclude-standard"], root).splitlines()
    return sorted({f for f in tracked + untracked if f})


def packages(root: str) -> list[tuple[str, str, bool]]:
    """(包目录的绝对路径, 包名, 是否有 lib target)"""
    meta = json.loads(
        run(["cargo", "metadata", "--no-deps", "--format-version", "1", "--locked"], root)
    )
    out = []
    for p in meta["packages"]:
        has_lib = any("lib" in t["kind"] for t in p["targets"])
        out.append((os.path.dirname(p["manifest_path"]), p["name"], has_lib))
    return out


def dedupe(items: list) -> list:
    out = []
    for x in items:
        if x not in out:
            out.append(x)
    return out


def main() -> int:
    root = sys.argv[1] if len(sys.argv) > 1 else os.getcwd()
    files = changed_files(root)
    if not files:
        print("工作区没有改动。")
        return 0

    pkgs = packages(root)
    # 目录越长的越具体，先匹配。
    pkgs.sort(key=lambda p: len(p[0]), reverse=True)

    lib_crates: list[str] = []
    bin_crates: list[str] = []
    test_checks: list[tuple[str, str]] = []
    workspace_wide = False
    zgx = False
    relay = False
    root_triggers = {"Cargo.toml", "Cargo.lock", "rust-toolchain.toml", ".cargo/config.toml"}

    for f in files:
        if f in root_triggers:
            workspace_wide = True
            continue
        if f.startswith("apps/zgx/"):
            zgx = True
            continue
        if f.startswith("relay/"):
            relay = True
            continue
        if not f.startswith(("crates/", "apps/nia/")):
            continue  # 文档、脚本、CI 配置等与 Rust 编译无关

        match = None
        for pdir, name, has_lib in pkgs:
            rel = os.path.relpath(f, pdir)
            if rel == os.pardir or rel.startswith(os.pardir + os.sep):
                continue
            match = (pdir, name, has_lib)
            break
        if match is None:
            continue
        pdir, name, has_lib = match

        rel = os.path.relpath(f, pdir)
        parts = rel.split(os.sep)
        # tests/<名字>.rs → 只 check 那个集成测试目标
        if len(parts) == 2 and parts[0] == "tests" and parts[1].endswith(".rs"):
            test_checks.append((name, parts[1][: -3]))
        elif rel.startswith("src" + os.sep + "bin" + os.sep) or rel == "src/main.rs":
            bin_crates.append(name)
        elif has_lib:
            lib_crates.append(name)
        else:
            bin_crates.append(name)

    lib_crates = dedupe(lib_crates)
    bin_crates = dedupe(bin_crates)
    test_checks = dedupe(test_checks)

    cmds: list[list[str]] = []
    if workspace_wide:
        cmds.append(["cargo", "check", "--locked", "--workspace", "--lib"])
    if lib_crates:
        cmds.append(
            ["cargo", "check", "--locked", *sum((["-p", c] for c in lib_crates), []), "--lib"]
        )
    if bin_crates:
        cmds.append(
            ["cargo", "check", "--locked", *sum((["-p", c] for c in bin_crates), []), "--bins"]
        )
    for crate, tname in test_checks:
        cmds.append(["cargo", "check", "--locked", "-p", crate, "--test", tname])

    for cmd in cmds:
        print("$ " + " ".join(cmd))
        if not os.environ.get("NIA_DEV_DRY"):
            subprocess.run(cmd, cwd=root, check=True)

    if zgx:
        print("提示：apps/zgx 有改动 → scripts/dev.sh zgx-check（独立 workspace，不在这里编）")
    if relay:
        print("提示：relay 有改动 → scripts/dev.sh relay（npm test）")
    if not cmds and not zgx and not relay:
        print("没有需要编译的 Rust 改动。")
    return 0


if __name__ == "__main__":
    sys.exit(main())
