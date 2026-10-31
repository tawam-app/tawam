#!/usr/bin/env python3
"""Copies what the website needs from the apps into site/.

- Rubik (the apps' typeface) as WOFF, with its licence.
- The apps' icon font (Material's rounded icons, tree-shaken to the icons
  the app uses) as WOFF: run after a release build of the Linux app.
- Screenshots from `just screens`, as WebP.
- The app icon for the favicon and link previews.

Needs only Python 3 and ImageMagick (`convert`), like `just brand`.
Run with `just site-assets`.
"""

import shutil
import struct
import subprocess
import sys
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SITE = ROOT / "site"
SCREENS = ROOT / "app/build/screens"
ICON_FONT = (
    ROOT / "app/build/linux/x64/release/bundle/data/flutter_assets/fonts/MaterialIcons-Regular.otf"
)

# Screenshot → (name on the site, rows of the 2x shot to keep or None for all, width).
SHOTS = {
    "phone-connected-battery-ok": ("phone", 1330, 640),
    "desktop-phones": ("desktop", None, 1440),
}


def woff(sfnt: bytes) -> bytes:
    """WOFF 1.0: the font's tables, each zlib-compressed. Python's standard
    library is enough, unlike WOFF 2's Brotli and glyph transforms."""
    flavor, count = struct.unpack(">IH", sfnt[:6])
    tables = []
    for i in range(count):
        tag, checksum, offset, length = struct.unpack(">4sIII", sfnt[12 + 16 * i : 28 + 16 * i])
        data = sfnt[offset : offset + length]
        packed = zlib.compress(data, 9)
        tables.append((tag, checksum, len(data), packed if len(packed) < len(data) else data))
    tables.sort()
    header_size = 44 + 20 * count
    directory, body = b"", b""
    sfnt_size = 12 + 16 * count
    for tag, checksum, length, data in tables:
        directory += struct.pack(">4sIIII", tag, header_size + len(body), len(data), length, checksum)
        body += data + b"\0" * (-len(data) % 4)
        sfnt_size += length + (-length % 4)
    header = struct.pack(
        ">4sIIHHIHHIIIII",
        b"wOFF", flavor, header_size + len(body), count, 0, sfnt_size, 1, 0, 0, 0, 0, 0, 0,
    )
    return header + directory + body


def main() -> int:
    fonts = SITE / "fonts"
    images = SITE / "img"
    fonts.mkdir(exist_ok=True)
    images.mkdir(exist_ok=True)

    app_fonts = ROOT / "app/assets/fonts"
    (fonts / "rubik.woff").write_bytes(woff((app_fonts / "Rubik.ttf").read_bytes()))
    shutil.copy(app_fonts / "OFL.txt", fonts / "Rubik-OFL.txt")
    if not ICON_FONT.exists():
        print(f"missing {ICON_FONT.relative_to(ROOT)}: run `flutter build linux --release` in app/ first", file=sys.stderr)
        return 1
    (fonts / "icons.woff").write_bytes(woff(ICON_FONT.read_bytes()))

    for shot, (name, rows, width) in SHOTS.items():
        for theme in ("light", "dark"):
            source = SCREENS / f"{shot}-{theme}.png"
            if not source.exists():
                print(f"missing {source.relative_to(ROOT)}: run `just screens` first", file=sys.stderr)
                return 1
            crop = ["-crop", f"x{rows}+0+0", "+repage"] if rows else []
            subprocess.run(
                ["convert", source, *crop, "-resize", f"{width}x", "-quality", "84",
                 images / f"{name}-{theme}.webp"],
                check=True,
            )

    brand = ROOT / "brand"
    shutil.copy(brand / "icon-small.svg", SITE / "favicon.svg")
    shutil.copy(brand / "png/icon-512.png", images / "icon-512.png")
    subprocess.run(
        ["convert", brand / "png/icon-512.png", "-resize", "180x180", images / "apple-touch-icon.png"],
        check=True,
    )
    for path in sorted([*fonts.iterdir(), *images.iterdir()]):
        print(f"{path.relative_to(ROOT)}  {path.stat().st_size // 1024} KB")
    return 0


if __name__ == "__main__":
    sys.exit(main())
