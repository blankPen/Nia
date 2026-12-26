"""Summarize paired audit shots and streaming_cost logs. Requires Pillow."""
import argparse
import hashlib
import json
from pathlib import Path
import re

from PIL import Image, ImageChops


def pixels(a, b, size):
    with Image.open(a) as left, Image.open(b) as right:
        if left.size != size or right.size != size:
            raise ValueError(f"{a}: wrong viewport")
        channels = ImageChops.difference(left.convert("RGBA"), right.convert("RGBA")).split()
    mask = channels[0]
    for channel in channels[1:]:
        mask = ImageChops.lighter(mask, channel)
    return dict(changed_pixels=size[0]*size[1] - mask.histogram()[0], bounds=mask.getbbox(),
                sha256=[hashlib.sha256(p.read_bytes()).hexdigest() for p in (a, b)])


def streaming(path):
    log = path.read_text(encoding="utf-8")
    if "test result: ok. 1 passed" not in log or "reply: 41697 bytes in 1738 chunks of 24" not in log:
        raise ValueError(f"{path}: unexpected benchmark")
    buckets = {}
    for line in log.splitlines():
        if ": per-chunk time by reply length" in line:
            name = line.split(": per-chunk")[0]
            buckets[name] = []
        match = re.fullmatch(r"\s*(\d+)-\s*(\d+) KB\s+([\d.]+)\s+([\d.]+)\s+\(max ([\d.]+)\)", line)
        if match:
            lo, hi, median, p90, peak = match.groups()
            buckets[name].append([int(lo), int(hi), float(median), float(p90), float(peak)])
    if len(buckets) != 4 or any([b[0] for b in group] != list(range(0, 44, 4)) for group in buckets.values()):
        raise ValueError(f"{path}: incomplete buckets")
    return buckets


def measure(root):
    shots = root / "shots"
    info = (shots / "build.txt").read_text().splitlines()
    results = {}
    for view, size in (("chat", (1920, 1280)), ("shell", (2400, 1600)), ("gallery-composer", (2480, 1640))):
        for theme in ("dark", "light"):
            pair = [shots / f"{theme}-{n}" / (view + ".png") for n in (1, 2)]
            results[f"{theme}/{view}"] = pixels(*pair, size)
        if results[f"dark/{view}"]["sha256"][0] == results[f"light/{view}"]["sha256"][0]:
            raise ValueError(f"{view}: identical themes")
    return dict(build=info, shots=results,
                columns=["from_KiB", "to_KiB", "median", "p90", "max"],
                units="microseconds except script calls (count)",
                streaming=[streaming(root / name) for name in ("stream.log", "stream-2.log", "stream-3.log")])


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("root", type=Path)
    result = measure(parser.parse_args().root)
    print(json.dumps(result, indent=2))
