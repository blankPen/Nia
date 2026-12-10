#!/usr/bin/env python3
"""Make every platform's app icon from the character art in assets/brand.

    scripts/make-app-icons.py     (needs Pillow and Xcode 26+ for the .icon)

The icon is the character from assets/brand/logo_cool_black.png on a black
rounded tile — the art the brand ships for dark places, so a launcher and the
app never show two different faces. Where a platform can follow the system it
gets both light and dark; where it can't (Windows, Linux) it gets the dark tile,
which reads on any taskbar. It also writes the logo the apps draw themselves:
the mark alone, because that one has to follow the UI's tint.

The results are committed, so packaging needs none of this. Run it when the art
changes. dist/macos/Nia.icon/icon.json and the Android colours are written by
hand; icon.json is tuned to render this art in Icon Composer.
"""

import io
import re
from pathlib import Path

from PIL import Image, ImageChops, ImageDraw, ImageFilter

ROOT = Path(__file__).resolve().parent.parent
ART = ROOT / "dist/icon"
BRAND = ROOT / "assets/brand"
CHARACTER = BRAND / "logo_cool_black.png"
DOCUMENT = ROOT / "dist/macos/Nia.icon"

INK = "#141418"
IVORY = "#F4F1EA"
MARK = re.search(r' d="([^"]+)"', (ART / "nia-mark-solid-ink.svg").read_text()).group(1)

# The mark on its 1024 canvas is 700 wide. For a small space, a browser tab or a
# logo in an app, it's framed square with the canvas's margin taken off: every
# caller draws it in a square box, and some stretch what doesn't fit.
TIGHT_AT, TIGHT = 122, 780
LOGO = re.sub(
    r"(-?\d+\.\d+),(-?\d+\.\d+)",
    lambda m: f"{float(m[1]) - TIGHT_AT:.2f},{float(m[2]) - TIGHT_AT:.2f}",
    MARK,
)

CORNER_OVER_TILE = 185.4 / 824

# The tile behind the character: solid black everywhere, so the figure's white
# outline is what reads and no platform shows a gradient the others don't.
TILE = (0, 0, 0)
# How much of the tile the character's bounding box covers, and how far up from
# the centre it sits (a fraction of the tile's side) — the shoulders run off the
# bottom edge, as a bust should.
ART_OVER_TILE = 0.82
ART_LIFT = 0.01
# Windows and favicons get a frame too small for a bust: the same head, zoomed.
HEAD_OVER_TILE = 0.78
HEAD_SHARE = 0.6

# The mark's squares, by row, and where the finished icon has a square in each.
GRID = ("11101", "11011", "10111")
ROW_CENTRES = (370, 512, 655)
FIRST_SQUARE_X, MARK_LEFT, MARK_TOP, MARK_BOTTOM = 225, 162, 306, 718



def character():
    """The character alone: the art with its clear margin cut off."""
    art = Image.open(CHARACTER).convert("RGBA")
    return art.crop(art.getchannel("A").getbbox())


def head(art):
    """The top of the character — ears and face — for a frame too small for a
    bust: at 16 pixels the whole figure is a smudge, the face still reads."""
    return art.crop((0, 0, art.width, round(art.height * HEAD_SHARE)))


def solid(size, color):
    return Image.new("RGBA", (size, size), tuple(color) + (255,))


def rounded(size, radius):
    mask = Image.new("L", (size, size), 0)
    ImageDraw.Draw(mask).rounded_rectangle((0, 0, size - 1, size - 1), radius=radius, fill=255)
    return mask


def tile(size, art, tile_side=None, frac=ART_OVER_TILE, lift=ART_LIFT):
    """The character on its black tile, clear outside the rounded corners."""
    tile_side = tile_side or size
    at = (size - tile_side) // 2
    mask = rounded(tile_side, round(tile_side * CORNER_OVER_TILE))
    icon = Image.new("RGBA", (size, size))
    icon.paste(solid(tile_side, TILE), (at, at), mask)
    height = round(tile_side * frac)
    figure = art.resize((round(art.width * height / art.height), height), Image.LANCZOS)
    placed = Image.new("RGBA", (size, size))
    placed.alpha_composite(figure, ((size - figure.width) // 2, round((size - height) / 2 - lift * tile_side)))
    inside = Image.new("L", (size, size), 0)
    inside.paste(mask, (at, at))
    icon.alpha_composite(Image.composite(placed, Image.new("RGBA", (size, size)), inside))
    return icon


def inset(icon, size, tile):
    """The finished icon at `tile` pixels, centred on a clear `size` canvas."""
    canvas = Image.new("RGBA", (size, size))
    scaled = icon.resize((tile, tile), Image.LANCZOS)
    at = (size - tile) // 2
    canvas.alpha_composite(scaled, (at, at))
    return canvas


def macos_before_26(art):
    # Apple's grid: an 824 tile on 1024, shadow baked in. The dmg shows it too.
    size, tile_side = 1024, 824
    shadow = Image.new("RGBA", (size, size))
    cast = Image.new("RGBA", (size, size))
    ImageDraw.Draw(cast).rounded_rectangle(
        (100, 112, 100 + tile_side, 112 + tile_side),
        radius=tile_side * CORNER_OVER_TILE,
        fill=(0, 0, 0, 90),
    )
    shadow.alpha_composite(cast.filter(ImageFilter.GaussianBlur(14)))
    shadow.alpha_composite(tile(size, art, tile_side))
    return shadow


def head_tile(size, art, tile_side):
    """The face on its tile, for a frame too small for a bust."""
    at = (size - tile_side) // 2
    mask = rounded(tile_side, round(tile_side * CORNER_OVER_TILE))
    icon = Image.new("RGBA", (size, size))
    icon.paste(solid(tile_side, TILE), (at, at), mask)
    face = head(art)
    height = round(tile_side * HEAD_OVER_TILE)
    face = face.resize((round(face.width * height / face.height), height), Image.LANCZOS)
    placed = Image.new("RGBA", (size, size))
    placed.alpha_composite(face, ((size - face.width) // 2, round((size - height) / 2 + 0.02 * tile_side)))
    inside = Image.new("L", (size, size), 0)
    inside.paste(mask, (at, at))
    icon.alpha_composite(Image.composite(placed, Image.new("RGBA", (size, size)), inside))
    return icon


def windows_ico(path):
    """`frames`: the head for the three sizes a taskbar draws, the bust above."""
    art = character()
    frames = []
    for size in (16, 24, 32, 48, 64, 128, 256):
        tile_side = size - 2 * round(size / 32)
        if size <= 32:
            frames.append(head_tile(size, art, tile_side))
        else:
            frames.append(inset(tile(tile_side, art), size, tile_side))
    frames[-1].save(path, format="ICO", sizes=[f.size for f in frames], append_images=frames[:-1], bitmap_format="png")


def ios_icon(art, tinted=False):
    """iOS draws its own corners, so its icons are square and opaque: the tile's
    black run out past them, and the figure on top. Tinted is grayscale on
    black, which the system colours itself."""
    size = 1024
    square = solid(size, TILE)
    height = round(size * ART_OVER_TILE)
    figure = art.resize((round(art.width * height / art.height), height), Image.LANCZOS)
    square.alpha_composite(figure, ((size - figure.width) // 2, round((size - height) / 2 - ART_LIFT * size)))
    if tinted:
        gray = square.convert("L").point(lambda v: min(255, round(v * 1.15)))
        return Image.merge("RGB", (gray, gray, gray))
    return square.convert("RGB")


def adaptive_favicon():
    """A tab icon that follows the system: ink on a light tab, ivory on a dark one."""
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {TIGHT} {TIGHT}">\n'
        "<style>\n"
        f".mark{{fill:{INK}}}\n"
        f"@media (prefers-color-scheme:dark){{.mark{{fill:{IVORY}}}}}\n"
        "</style>\n"
        f'<path class="mark" d="{LOGO}"/>\n'
        "</svg>\n"
    )


def android_foreground(size, art=None, silhouette=False):
    """The adaptive icon's foreground: the figure on a clear 108dp canvas, so the
    black tile stays the background layer's, and the mark stays inside the 66dp
    safe circle a launcher crops to. `silhouette` is the monochrome layer, which
    the system tints itself."""
    art = character() if art is None else art
    inside = Image.new("RGBA", (size, size))
    height = round(size * 0.47)
    figure = art.resize((round(art.width * height / art.height), height), Image.LANCZOS)
    if silhouette:
        figure = Image.merge("RGBA", (Image.new("L", figure.size, 255),) * 3 + (figure.getchannel("A"),))
    inside.alpha_composite(figure, ((size - figure.width) // 2, (size - height) // 2))
    return inside


def logo_svg(fill):
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {TIGHT} {TIGHT}">'
        f'<path fill="{fill}" d="{LOGO}"/></svg>\n'
    )


def svg_with_png(png, size):
    """An SVG that carries the raster tile, so the file stands on its own."""
    data = io.BytesIO()
    png.save(data, format="PNG", optimize=True)
    import base64

    return (
        '<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" '
        f'width="1024" height="1024" viewBox="0 0 1024 1024">\n'
        f'<image width="1024" height="1024" href="data:image/png;base64,{base64.b64encode(data.getvalue()).decode()}"/>\n'
        "</svg>\n"
    )


def main():
    art = character()

    # macOS. The Icon Composer document carries the figure alone; icon.json
    # paints the tile under it.
    (DOCUMENT / "Assets").mkdir(parents=True, exist_ok=True)
    for stale in ("Assets/mark.svg",):
        (DOCUMENT / stale).unlink(missing_ok=True)
    layer = Image.new("RGBA", (1024, 1024))
    height = round(1024 * ART_OVER_TILE)
    figure = art.resize((round(art.width * height / art.height), height), Image.LANCZOS)
    layer.alpha_composite(figure, ((1024 - figure.width) // 2, round((1024 - height) / 2 - ART_LIFT * 1024)))
    layer.save(DOCUMENT / "Assets/character.png", optimize=True)
    macos_before_26(art).save(ROOT / "dist/macos/icon-1024.png")

    # Linux and Windows.
    linux = inset(tile(896, art), 1024, 896)
    linux.save(ROOT / "dist/nia.png")
    (ROOT / "dist/nia.svg").write_text(svg_with_png(inset(tile(512, art), 512, 512), 1024))
    windows_ico(ROOT / "dist/windows/nia.ico")

    # iOS.
    ios = ROOT / "apps/ios/Nia/Assets.xcassets/AppIcon.appiconset"
    ios_icon(art).save(ios / "AppIcon1024.png")
    ios_icon(art).save(ios / "AppIcon1024-dark.png")
    ios_icon(art, tinted=True).save(ios / "AppIcon1024-tinted.png")

    # Android. The foreground is a bitmap at each density; the background colour
    # and the tile's gradient live in res/drawable and res/values.
    res = ROOT / "apps/android/app/src/main/res"
    for stale in ("drawable/ic_launcher_foreground.xml",):
        (res / stale).unlink(missing_ok=True)
    for density, size in (("mdpi", 108), ("hdpi", 162), ("xhdpi", 216), ("xxhdpi", 324), ("xxxhdpi", 432)):
        out = res / f"drawable-{density}"
        out.mkdir(parents=True, exist_ok=True)
        android_foreground(size, art).save(out / "ic_launcher_foreground.png", optimize=True)
        android_foreground(size, art, silhouette=True).save(out / "ic_launcher_monochrome.png", optimize=True)

    # The logo the apps draw themselves. Desktop and zgx tint it, iOS and Android
    # take its shape only. After changing it, run apps/zgx/tools/icon_svgs.py.
    (ROOT / "assets/icons/nia-logo.svg").write_text(logo_svg("currentColor"))
    (ROOT / "apps/zgx/ui/assets/icons/ui/nia-logo.svg").write_text(logo_svg("currentColor"))
    (ROOT / "apps/ios/Nia/Assets.xcassets/nia-logo.imageset/nia-logo.svg").write_text(logo_svg("#000000"))
    (ROOT / "apps/android/icons/nia.svg").write_text(logo_svg("#000000"))

    # zgx's sample project pictures: Nia's, and the iOS app's.
    favicons = ROOT / "apps/zgx/ui/assets/favicons"
    inset(tile(60, art), 64, 60).save(favicons / "nia.png")
    ios_icon(art).resize((64, 64), Image.LANCZOS).save(favicons / "ios.png")


if __name__ == "__main__":
    main()
