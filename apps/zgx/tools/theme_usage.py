#!/usr/bin/env python3
"""Sample Nia theme tokens and map static references to their source lines.

python3 -B apps/zgx/tools/theme_usage.py --html target/theme-usage.html
Omit --html for JSON. Requires the same zgx as scripts/dev.sh ui.
"""
import argparse
from collections import defaultdict
import json
from pathlib import Path
import re
import shutil
import subprocess
import tempfile

from theme_audit import PATTERNS, ROOT, SOURCES

HERE = Path(__file__).resolve().parent
DESKTOP = HERE.parent
UI = DESKTOP / "ui"
MODES = ["light.solid", "light.glass", "dark.solid", "dark.glass"]
INPUTS = ("background shell pane card group popup field raised text muted faint accent success warning danger info terminal".split()
          + [f"series.{n}" for n in range(1, 7)] + [f"syntax.{n}" for n in range(1, 13)] + [f"ansi.{n}" for n in range(1, 17)])
# Two contrasting colours exercise both lightening and darkening. Dependencies
# found this way are observations, not a proof about every possible input.
SAMPLES = ["#194267", "#f4bf85"]


def theme_keys(tree, prefix=""):
    for key, child in tree.items():
        name = prefix + key
        if isinstance(child, dict):
            yield from theme_keys(child, name + ".")
        else:
            yield name


def probe(zgx, names):
    with tempfile.TemporaryDirectory(prefix="nia-theme-") as tmp:
        ui = Path(tmp) / "ui"
        shutil.copytree(UI / "ds", ui / "ds")
        shutil.copytree(UI / "locales", ui / "locales")
        for name in [".luaurc", "theme.luau", "themes_fixture_data.luau"]:
            shutil.copy(UI / name, ui / name)

        def run(*args):
            result = subprocess.run([zgx, *args], cwd=tmp, text=True, capture_output=True, timeout=90)
            if result.returncode:
                raise RuntimeError((result.stdout + result.stderr)[-2400:])
            return result.stdout

        run("types", "ui")
        types = (ui / ".zgx/types.d.luau").read_text()
        names = set(names) | set(re.findall(r'"(nia\.[\w.]+)"', types))
        for file in (ui / "ds/themes").glob("nia-*.json"):
            tree = json.loads(re.sub(r"(?m)^\s*//.*$", "", file.read_text()))
            names.update(theme_keys(tree["tokens"]))
        names.update(f"terminal.ansi.{i}" for i in range(16))
        names.update(["menu.bg", "menu.hover", "terminal.background", "terminal.foreground",
                      "terminal.cursor", "terminal.cursor_text", "terminal.selection_background",
                      "terminal.selection_foreground"])
        config = "".join(f"{key}={{{', '.join(map(json.dumps, values))}}},"
                         for key, values in [("names", sorted(names)), ("keys", INPUTS), ("colors", SAMPLES)])
        (ui / "usage_config.luau").write_text("return {" + config + "}\n")
        shutil.copy(HERE / "theme_usage.luau", ui / "app.luau")
        shutil.copy(HERE / "theme_usage_probe.luau", ui / "usage.test.luau")
        output = run("test", "ui", "Nia theme usage probe")
    # The CLI's progress messages can split Luau's buffered stdout mid-line.
    output = re.sub(r"ok +Nia theme usage probe \([^)]+\)\n|1 passed, 0 failed\n", "", output)
    rows = defaultdict(dict)
    for line in output.splitlines():
        if line.startswith("NIA|"):
            _, mode, name, value, draft, changed = line.split("|")
            if mode not in MODES or mode in rows[name] or not re.fullmatch(r"#[\da-fA-F]{8}(?:/#[\da-fA-F]{8})*", value):
                raise ValueError(f"Invalid probe row: {line}")
            rows[name][mode] = (value, changed.split(",") if changed else [])
            if value != draft:
                raise ValueError(f"Opening an unchanged draft changed {mode} {name}: {value} -> {draft}")
    for mode in MODES:
        if "background" not in rows["nia.window"].get(mode, ("", []))[1]:
            raise ValueError(f"{mode} window did not react to background. Check the zgx probe.")
    return rows


# Only resolve complete strings. Interpolation is reported as a pattern,
# never attributed to every token matching the pattern.
STATIC = re.compile(r"""(?P<quote>["'`])(?P<dollar>\$?)(?P<name>[\w.]+)(?P=quote)""")
DYNAMIC = re.compile(r"`\$((?:[\w.]+|\{[^{}`]+\})+)`")
HEX = re.compile(r"""(?<=["'\s=])#(?:[\da-fA-F]{6}|[\da-fA-F]{8}|[\da-fA-F]{3,4})(?=["'\s;,)])""")
REQUIRE = re.compile(r"""require\(["']@(ds|self)/([\w/]+)["']\)""")
DS_USE = re.compile(r"""(?<![\w"'\x60.])ds\.(\w+)""")
LOOKUP = re.compile(r"(?:theme\.get|colou?r|ink|token)\(\s*$")
FORM = set("field text_field text_area search_field token_field stepper select dropdown date_picker "
           "checkbox radio slider switch segmented shortcut_recorder button toggle_button split_button icon_button".split())
POPUP = set("dialog glass menu menu_at command_palette editor_menu selection_menu context_menu "
            "tooltip hover_card toast lightbox island emoji_picker model_picker".split())


def section(path):
    parts = path.parts
    if parts[0] == "plugins-sdk":
        return "plugins-sdk"
    if parts[1] == "screens" and len(parts) == 3:
        return "screens/shared"
    if parts[0] != "ui" or parts[1] in ("templates", "screens"):
        return "/".join(parts[:2] if parts[0] != "ui" else parts[1:3])
    if parts[1] == "ds":
        return "ds/forms" if path.stem in FORM else "ds/popups" if path.stem in POPUP else "ds/other"
    return "account" if parts[1] == "account" else "window"


def sources():
    for folder in ("ui", "plugins-builtin", "plugins-dev", "plugins-sdk"):
        for file in sorted((DESKTOP / folder).rglob("*.luau")):
            path = file.relative_to(DESKTOP)
            if {"tests", "demos", ".zgx"} & set(path.parts):
                continue
            if "fixture" in file.stem or file.stem.endswith(("_stub", ".test")):
                continue
            if file.stem in {"gallery", "test_english", "composer_transition_preview", "icon_svgs",
                             "file_icons_map", "locale_en", "emoji_data", "palette", "tokens", "palettes"}:
                continue
            yield path


def exports():
    """Follow the direct ds.Widget imports and re-exports in ds/init.luau."""
    keys = {}
    for line in (UI / "ds/init.luau").read_text().splitlines():
        item = re.match(r"\s*(?:local )?(\w+) = (.+)", line)
        if not item:
            continue
        name, value = item.groups()
        source = REQUIRE.match(value)
        via = value.split(".")[0]
        if source:
            keys[name] = source[2]
        elif via in keys:
            keys[name] = keys[via]
    return keys


def references():
    files, candidates = {}, set()
    aliases = exports()
    for path in sources():
        uses, via = defaultdict(set), defaultdict(set)
        code = (DESKTOP / path).read_text()
        code = re.sub(r"--\[(=*)\[.*?\]\1\]", lambda m: "\n" * m[0].count("\n"), code, flags=re.S)
        for i, line in enumerate(code.splitlines(), 1):
            if line.lstrip().startswith(("--", "//")):
                continue
            line = re.split(r"\s+--(?:\s|$)", line, maxsplit=1)[0]
            for match in STATIC.finditer(line):
                name = match["name"]
                if match["dollar"] or LOOKUP.search(line[:match.start()]) or name.startswith(
                        ("nia.", "palette.", "text.", "terminal.", "surface.", "border.", "accent.")):
                    candidates.add(name)
                    uses[name].add(i)
            for hit in DYNAMIC.findall(line):
                # Dialog sizes interpolate the width, not a colour.
                if "{" in hit and hit.startswith(("nia.", "palette.")) and "props.size" not in hit:
                    uses[re.sub(r"\{[^}]+\}", "*", hit)].add(i)
            for color in HEX.findall(line):
                uses[color.lower()].add(i)
            for prefix, component in REQUIRE.findall(line):
                if prefix == "ds" or path.parent.name == "ds":
                    via[component].add(i)
            for name in DS_USE.findall(line):
                if name in aliases and path != Path("ui", "ds", aliases[name] + ".luau"):
                    via[aliases[name]].add(i)
        files[str(path)] = {"section": section(path), "refs": uses, "via": via}
    return files, candidates


# Other renderers don't use zgx values. Keep these source candidates
# separate from the measured desktop values, even for similarly named roles.
NATIVE = re.compile(r"\b(?:Palette|ColorRole|MaterialTheme\.colorScheme|scheme|UIColor)\.\w+"
                    r"|\b(?:ColorRole|TerminalColor)::\w+")


def platform_refs():
    files = {}
    for folder, pattern in SOURCES.items():
        if pattern == "*.luau":
            continue
        for file in sorted((ROOT / folder).rglob(pattern)):
            path = file.relative_to(ROOT)
            if {"tests", "Generated"} & set(path.parts) or file.stem.endswith("_tests") or file.stem == "audit_shots":
                continue
            data = file.read_text()
            if file.suffix == ".rs":
                data = re.split(r"#\[cfg\(test\)\]\s*(?:pub\s+)?mod tests\b", data, maxsplit=1)[0]
            refs = defaultdict(set)
            for i, line in enumerate(data.splitlines(), 1):
                if line.lstrip().startswith(("//", "/*", "*")):
                    continue
                for hit in NATIVE.finditer(line):
                    refs[hit[0]].add(i)
                if PATTERNS[file.suffix].search(line):
                    refs["literal"].add(i)
            if refs:
                files[str(path)] = {k: sorted(v) for k, v in sorted(refs.items())}
    return files


def collect(zgx):
    files, names = references()
    colors = probe(zgx, names)
    # A generated table of raw colour steps, used by avatars and the picker.
    palette = {}
    for line in (UI / "ds/palette.luau").read_text().splitlines():
        group = re.match(r"\s*(\w+) = \{", line)
        if group:
            for step, value in re.findall(r'\["(\d+)"\] = "(#\w+)"', line):
                palette[f"palette.{group[1]}.{step}"] = value
    for entry in files.values():
        for key in ("refs", "via"):
            entry[key] = {name: sorted(lines) for name, lines in sorted(entry[key].items())
                          if key == "via" or name in colors or name in palette or name.startswith("#")
                          or ("*" in name and (name.startswith("palette.") or
                              any(re.fullmatch(re.escape(name).replace(r"\*", r"[^.]+"), t) for t in colors)))}
    return {"modes": MODES, "keys": INPUTS, "samples": SAMPLES, "colors": dict(sorted(colors.items())),
            "palette": palette, "files": files, "platforms": platform_refs()}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--zgx", default=shutil.which("zgx") or str(Path.home() / "zgx-cli/bin/zgx"))
    parser.add_argument("--html", type=Path, help="Write the offline viewer here instead of JSON on stdout")
    args = parser.parse_args()
    zgx = shutil.which(str(Path(args.zgx).expanduser()))
    if not zgx:
        parser.error("zgx not found. Pass --zgx with the path to the zgx executable.")
    data = collect(str(Path(zgx).resolve()))
    payload = json.dumps(data, ensure_ascii=False, sort_keys=True, separators=(",", ":"))
    if args.html:
        template = (HERE / "theme_usage.html").read_text()
        args.html.parent.mkdir(exist_ok=True, parents=True)
        args.html.write_text(template.replace("/*DATA*/", payload.replace("<", r"\u003c")), encoding="utf-8")
    else:
        print(payload)


if __name__ == "__main__":
    main()
