#!/usr/bin/env python3
"""Inventory source lines worth reviewing when a theme doesn't reach a colour.

Run from the repo root. This is a static review aid, not a parser or a gate.
Counts refer to lines, even when a line has several colours.
"""
from collections import defaultdict
from pathlib import Path
import re

ROOT = Path(__file__).resolve().parents[3]
SOURCES = {
    "apps/zgx/ui": "*.luau",
    "apps/zgx/plugins-builtin": "*.luau",
    "apps/zgx/plugins-dev": "*.luau",
    "apps/zgx/plugins-sdk": "*.luau",
    "apps/zgx/src": "*.rs",
    "apps/android/app/src/main": "*.kt",
    "apps/ios/Nia": "*.swift",
    "crates/mobile/src": "*.rs",
}
# Avoid Luau's #added (length operator), hash constants and CSS selectors.
HEX = r"(?<=[\"'\s=])#(?:[0-9a-fA-F]{6}|[0-9a-fA-F]{8}|[0-9a-fA-F]{3,4})(?=[\"'\s;,)])"
PALETTE = r"\$palette\.|[\"`']palette\.|[\"']@(?:self|ds)/palette[\"']|\{palette\."
FUNCTION = r"\b(?:rgba?|hsla?|oklch)\(\s*[.\d]|\bvec[34]\(\s*[\d.]+,\s*[\d.]+,\s*[\d.]+"
RUST = r"\b(?:Color\(\d|Rgba\(\[\d|Color::(?:BLACK|WHITE)|(?:0x[\da-fA-F]{6,8})\b)"
MOBILE = (r"\b0x[0-9a-fA-F]{6,8}\b|\bUIColor\((?:white|red|hue):\s*\d"
          r"|\bColor\(\s*\d|\bColor\.(?:White|Black|Red|Green|Blue|Yellow|Gray|Magenta|Cyan)\b"
          r"|\.(?:black|white|gray|red|green|blue|orange|yellow|purple|cyan|magenta|lightGray|darkGray"
          r"|system(?:Red|Blue|Orange|Gray\d?|Yellow|Green|Indigo|Mint|Pink|Purple|Brown|Cyan|Teal))\b")
PATTERNS = {
    ".luau": re.compile("|".join((HEX, PALETTE, FUNCTION))),
    ".rs": re.compile("|".join((HEX, RUST))),
    ".swift": re.compile(MOBILE),
    ".kt": re.compile(MOBILE),
}


def bucket(file, line):
    if file.suffix in (".kt", ".swift") or "mobile" in file.parts:
        if file.stem in ("Palette", "Theme", "palette", "color"):
            return "移动端基础色板及终端色表"
        return "移动端组件、资源与渲染代码（需逐项判断）"
    if file.name == "tokens.luau":
        return "设计系统的固定默认值与基础色阶引用"
    if file.name in ("palettes.luau", "host_bar.rs", "mermaid.rs"):
        return "对比度锚点、宿主保护层及图表渲染"
    if not PATTERNS[file.suffix].search(line.replace("#00000000", "")):
        return "纯透明占位（不影响色相）"
    return "桌面组件、插件、脚本与着色器（需逐项判断）"


def scan():
    groups = defaultdict(lambda: defaultdict(list))
    for folder, glob in SOURCES.items():
        for path in sorted((ROOT / folder).rglob(glob)):
            file = path.relative_to(ROOT)
            if {"tests", "demos", "Generated"} & set(file.parts):
                continue
            if ("fixture" in file.stem or file.stem.endswith(("_tests", "_stub"))
                    or file.name in ("icon_svgs.luau", "palette.luau", "gallery.luau", "audit_shots.rs")):
                continue
            data = path.read_text(encoding="utf-8")
            if file.suffix == ".rs":
                data = re.split(r"#\[cfg\(test\)\]\s*(?:pub\s+)?mod tests\b", data, maxsplit=1)[0]
            for n, line in enumerate(data.splitlines(), 1):
                if line.lstrip().startswith(("--", "//", "/*", "///")):
                    continue
                if PATTERNS[file.suffix].search(line):
                    groups[bucket(file, line)][file].append(n)
    return groups


def report():
    print("# 主题配色静态检查索引\n")
    print("判定、例外原因和参数说明见[配色指南](theme-colors.zh-CN.md)。行号相对仓库根目录，每组按命中行去重。")
    print("在仓库根目录运行 `python3 apps/zgx/tools/theme_audit.py > apps/zgx/docs/theme-color-index.md` 可刷新。\n")
    print("范围包括桌面 UI、模板、插件、桌面 Rust、Android 主源码、iOS 与移动 Rust。匹配十六进制色值、基础色阶、部分数值构造和系统色。")
    print("跳过示例、测试目录、夹具、生成绑定、图标表和基础色阶表。未解析素材、平台资源、拼接表达式及运行时继承。命中可能是遮罩、数学常量或回退值。")
    for group, files in sorted(scan().items()):
        print(f"\n## {group}\n")
        print(f"{len(files)} 个文件，{sum(map(len, files.values()))} 行。\n")
        for file, lines in files.items():
            print(f"- [{file}](../../../{file}#L{lines[0]})　{', '.join(map(str, lines))}")


if __name__ == "__main__":
    report()
