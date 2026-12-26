"""Read the frozen ZGX tree without checking it out. Python 3.9+, no packages."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import socket
import subprocess

ROOT = Path(__file__).resolve().parents[1]
PIN = "0912375dd626562b82d37e18fbe67b293649cce6"
TAG = "v4.0.1"
CONFIG = ROOT / "docs/tauri/scenarios.json"
APP = "apps/zgx/"
PLATFORMS = ("macOS", "Windows", "Linux")
KNOWN = "scripts/ci/zgx-known-failures.txt"
FIELDS = ("id", "owner", "entry", "action", "expected", "sources", "tests", "evidence", "platforms")


def git(*args, data=None):
    return subprocess.check_output(["git", *args], cwd=ROOT, input=data)


def commit(ref):
    return git("rev-parse", "--verify", "--end-of-options", ref + "^{commit}").decode().strip()


def tree():
    if commit(TAG) != PIN:
        raise ValueError("B01: tag mismatch")
    blobs = {}
    for line in git("ls-tree", "-rz", PIN, "--", "apps/zgx", KNOWN).split(b"\0"):
        if line:
            meta, name = line.split(b"\t", 1)
            if b" blob " in meta:
                blobs[name.decode()] = meta.split()[2].decode()
    return blobs


def read_blobs(blobs, paths):
    data = "".join(blobs[p] + "\n" for p in paths).encode()
    batch = git("cat-file", "--batch", data=data)
    offset = 0
    for path in paths:
        end = batch.index(b"\n", offset)
        size = int(batch[offset:end].split()[-1])
        yield path, batch[end+1:end+1+size].decode()
        offset = end + 2 + size


def test_id(path, name):
    return "OLD-" + hashlib.sha256((path + "\0" + name).encode()).hexdigest()[:16]


def scan(blobs):
    paths = sorted(p for p in blobs if p.endswith((".luau", ".rs")) or p == KNOWN)
    result = {key: [] for key in ("tests", "known", "persist", "system", "bridge", "ui")}
    for path, source in read_blobs(blobs, paths):
        if path == KNOWN:
            result["known"] = [s for s in source.splitlines() if s.strip() and not s.lstrip().startswith("#")]
            continue
        luau = path.endswith(".luau")
        if luau:
            pattern = r"""(?m)^\s*test\s*\(\s*("(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*')"""
        else:
            pattern = r"(?m)^[ \t]*#\[(?:\w+::)?test(?:\(.*?\))?\]\s*(?:#\[.*?\]\s*|//[^\n]*\n\s*)*(?:async\s+)?fn\s+(\w+)"
        suite = (path.startswith(APP + "ui/tests/") and path.endswith(".test.luau")
                 or path.startswith((APP + "src/", APP + "tests/")) and not luau)
        for match in re.finditer(pattern, source) if suite else ():
            name = match[1][1:-1] if luau else match[1]
            result["tests"].append(dict(id=test_id(path, name), path=path, name=name,
                                        line=source.count("\n", 0, match.start(1)) + 1))
        if ("/tests/" in path or path.endswith("_tests.rs")
                or not path.startswith((APP + "src/", APP + "ui/", APP + "plugins-builtin/"))
                or path.endswith("/demos/files_snapshot.luau")):
            continue
        lines = source.splitlines()
        for n, line in enumerate(lines, 1):
            s = line.strip()
            if s.startswith(("--", "//")):
                continue
            def add(kind, value):
                result[kind].append(dict(path=path, line=n, code=value))
            if luau and "ui.persist(" in s:
                add("persist", s if s.endswith(")") else " ".join(x.strip() for x in lines[n-1:n+2]))
            if re.search(r"ui\.(invoke|call_sync|call)\(|\bapp_(action|function)\(", s):
                add("bridge", s)
            if re.search(r"\b(menu|shortcut|keymap|hotkey|deep_link|open_url|new_window|keybindings)\b", s, re.I):
                add("system", s)
            if luau and re.search(r"\b(route|on_click|on_press|on_select|modal|popover|popup|command|dialog)\b", s):
                add("ui", s)
    if len({t["id"] for t in result["tests"]}) != len(result["tests"]):
        raise ValueError("B05: duplicate test identifiers")
    return result


def validate(rows, blobs, tests):
    errors, seen = [], set()
    for i, row in enumerate(rows):
        key = row.get("id") or f"row {i+1}"
        if key in seen:
            errors.append(f"{key}: duplicate")
        seen.add(key)
        for field in FIELDS:
            if not row.get(field) or not str(row[field]).strip():
                errors.append(f"{key}: missing {field}")
        for field in ("sources", "platforms", "tests"):
            if not isinstance(row.get(field), list):
                errors.append(f"{key}: invalid {field}")
                continue
            allowed = {"sources": blobs, "platforms": PLATFORMS, "tests": tests}[field]
            for item in row[field]:
                if item not in allowed:
                    errors.append(f"{key}: unknown {field} {item}")
    return errors or ([] if rows else ["B02: empty"])


WATCH = ("apps/zgx", "apps/nia", "crates", "Cargo.*", KNOWN, "scripts/package-*",
         ".github/workflows/release.yml")


def changes(old, new):
    lines = git("diff", "--no-renames", "--name-status", "-z", commit(old), commit(new),
                "--", *WATCH).decode().split("\0")
    return dict(zip(lines[1::2], lines[::2]))


def impact(rows, changed):
    # Unowned source changes cannot silently count as safe.
    return {p: dict(change=status, scenarios=[r["id"] for r in rows if p in r["sources"]])
            for p, status in changed.items()}


def blockers(rows, delta, report, evidence_dir):
    issues = []
    for path, item in delta.items():
        for key in item["scenarios"] or ["UNMAPPED"]:
            issues.append(f"{key}: changed {path}")
    for row in rows:
        key = row["id"]
        for platform in sorted(set(PLATFORMS) - set(row["platforms"])):
            issues.append(f"{key}/{platform}: missing platform")
        for platform in row["platforms"]:
            prefix = f"{key}/{platform}"
            record = report.get(key, {}).get(platform, {})
            if record.get("base") != PIN or record.get("result") != "pass":
                issues.append(f"{prefix}: missing verified pair")
                continue
            if record.get("old", {}).get("path") == record.get("new", {}).get("path"):
                issues.append(f"{prefix}: need independent captures")
            for side in ("old", "new"):
                entry = record.get(side, {})
                path = (evidence_dir / entry.get("path", "")).resolve()
                if (not path.is_relative_to(evidence_dir.resolve()) or not path.is_file()
                        or not path.stat().st_size or hashlib.sha256(path.read_bytes()).hexdigest() != entry.get("sha256")):
                    issues.append(f"{prefix}: invalid {side}")
    return issues


def isolate(out, blobs):
    out.mkdir(parents=True, exist_ok=False, mode=0o700)
    templates = [p for p in blobs if p.startswith(APP + "ui/templates/")]
    ports, envs = [], {}
    try:
        for side in ("old", "new"):
            sock = socket.socket()
            ports.append(sock)
            sock.bind(("127.0.0.1", 0))
            port = str(sock.getsockname()[1])
            data = out / side / "data"
            data.mkdir(parents=True)
            for path, body in read_blobs(blobs, templates):
                target = data / path[len(APP + "ui/"):]
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_bytes(body.encode())
            envs[side] = dict(NIA_DATA_DIR=str(data), NIA_IPC_PORT=port,
                              NIA_ZGX_ENGINE_DATA=str(data), NIA_ZGX_ENGINE_PORT=port)
        (out / "env.json").write_text(json.dumps(envs, indent=2) + "\n")
    finally:
        for sock in ports:
            sock.close()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("mode", choices=["index", "gate", "diff", "isolate"])
    parser.add_argument("--start", default=PIN)
    parser.add_argument("--end", default="HEAD")
    parser.add_argument("--out", type=Path)
    parser.add_argument("--report", type=Path)
    args = parser.parse_args()
    rows = json.loads(CONFIG.read_text(encoding="utf-8"))
    if args.mode == "diff":
        result = impact(rows, changes(args.start, args.end))
    else:
        blobs = tree()
        if args.mode == "isolate":
            if not args.out:
                parser.error("isolate needs a fresh --out directory")
            isolate(args.out.resolve(), blobs)
            return
        result = scan(blobs)
        tests = {t["id"] for t in result["tests"]}
        errors = validate(rows, blobs, tests)
        if errors:
            raise SystemExit("\n".join(errors))
        linked = {t for row in rows for t in row["tests"]}
        mapped = {p for row in rows for p in row["sources"]}
        gaps = sorted(p for p in blobs if p.startswith(APP + "ui/screens/") and p.endswith(".luau") and p not in mapped)
        unlinked = sorted(tests - linked)
        if args.mode == "gate":
            report = json.loads(args.report.read_text()) if args.report else {}
            changed = changes(PIN, args.end)
            if args.end == "HEAD":
                dirty = git("status", "--porcelain", "--no-renames", "-z", "--untracked-files=all",
                            "--", *WATCH).decode().split("\0")
                changed.update({line[3:]: line[:2] for line in dirty if line})
            issues = blockers(rows, impact(rows, changed), report,
                              args.report.parent if args.report else ROOT)
            if gaps or unlinked:
                issues.append(f"B03/B05: {len(gaps)} screens and {len(unlinked)} tests unclassified")
            if issues:
                raise SystemExit("\n".join(issues))
            return
        result.update(base=PIN, tag=TAG, blobs=blobs, scenarios=rows, unmapped_screens=gaps, unlinked_tests=unlinked)
    output = json.dumps(result, indent=2, ensure_ascii=False) + "\n"
    if args.out:
        args.out.write_text(output, encoding="utf-8")
    else:
        print(output, end="")


if __name__ == "__main__":
    main()
