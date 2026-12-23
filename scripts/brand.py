#!/usr/bin/env python3
"""Generates every Tawam brand asset from the geometry and colors below.

Edit this file, not the outputs, then run `just brand`. Writes:
  brand/                       master SVGs (mark, wordmark, logo, app icon) + PNG exports
  app/android/.../res/         adaptive launcher icon (vector drawables)
  app/assets/brand/            PNGs the Flutter app uses (Linux window icon)
  app/windows/runner/resources/app_icon.ico   Windows app icon (exe, window, taskbar)
  app/windows/runner/resources/toast_icon.png Windows toasts' app icon (shaded, see below)
  packaging/flatpak/icons/     hicolor icons named after the app ID

PNG export needs ImageMagick (`convert`) or, for iOS and Mac icons, Pillow;
SVG and XML output needs nothing.
"""

import shutil
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
APP_ID = "app.tawam.Desktop"

# Palette (see docs/brand.md for usage rules).
BLUE = "#1F66E5"  # Tawam blue: primary, icon background. 5.1:1 with white text
MINT = "#8CE8C8"  # Mint: second dot on blue or dark backgrounds
MINT_DEEP = "#12A57C"  # Deep mint: second dot on light backgrounds (3.1:1 on white)
INK = "#071A33"  # Ink: text, dark backgrounds
SKY = "#6EA8FF"  # Sky: blue on dark backgrounds (7.2:1 on ink)
WHITE = "#FFFFFF"

# The mark, in a 100x100 box: the bowl and two dots of the Arabic letter ت (the first
# letter of توأم, "twin"). The two dots are the twins: phone and desktop. The bowl is
# wide and shallow with a rising right end, as ت is written, so it doesn't read as a smiley.
BOWL = "M10 49 Q12 71 44 71 L62 71 Q88 71 90 33"
BOWL_WIDTH = 11
DOTS = [(39, 33), (61, 33)]
DOT_R = 9

# Wordmark: monoline geometric letters, same round-cap stroke as the bowl.
# Baseline y=80, x-height y=36, cap height y=12.
WORD_STROKE = 11
GLYPHS = [
    (0, "M0 12 H46 M23 12 V80"),  # T
    (54, "M44 58 A22 22 0 1 1 0 58 A22 22 0 1 1 44 58 M44 36 V80"),  # a
    (118, "M0 36 L13 80 L28 46 L43 80 L56 36"),  # w
    (194, "M44 58 A22 22 0 1 1 0 58 A22 22 0 1 1 44 58 M44 36 V80"),  # a
    (258, "M0 80 V36 M0 50 A14 14 0 0 1 28 50 V80 M28 50 A14 14 0 0 1 56 50 V80"),  # m
]
WORD_WIDTH = 314


def mark_elements(bowl, dot1, dot2):
    # Stroke attributes live on a <g> and circles say stroke="none": ImageMagick's SVG
    # renderer otherwise drops the round caps and outlines the dots in black.
    (x1, y1), (x2, y2) = DOTS
    return (
        f'<g fill="none" stroke="{bowl}" stroke-width="{BOWL_WIDTH}" '
        f'stroke-linecap="round" stroke-linejoin="round"><path d="{BOWL}"/></g>'
        f'<circle cx="{x1}" cy="{y1}" r="{DOT_R}" fill="{dot1}" stroke="none"/>'
        f'<circle cx="{x2}" cy="{y2}" r="{DOT_R}" fill="{dot2}" stroke="none"/>'
    )


def word_elements(color):
    paths = "".join(
        f'<path transform="translate({x} 0)" d="{d}"/>' for x, d in GLYPHS
    )
    return (
        f'<g fill="none" stroke="{color}" stroke-width="{WORD_STROKE}" '
        f'stroke-linecap="round" stroke-linejoin="round">{paths}</g>'
    )


def svg(view_box, body, title):
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="{view_box}" role="img">'
        f"<title>{title}</title>{body}</svg>\n"
    )


def mark_svg(bowl, dot1, dot2):
    return svg("0 0 100 100", mark_elements(bowl, dot1, dot2), "Tawam")


def word_svg(color):
    pad = WORD_STROKE / 2 + 1
    vb = f"{-pad} {12 - pad} {WORD_WIDTH + 2 * pad} {68 + 2 * pad}"
    return svg(vb, word_elements(color), "Tawam")


def logo_svg(bowl, dot1, dot2, text):
    # Mark at the left; wordmark scaled so its cap top lines up with the dots' top and
    # its baseline with the bottom of the bowl.
    scale = 0.665
    body = mark_elements(bowl, dot1, dot2) + (
        f'<g transform="translate(117 {24 - 6.5 * scale}) scale({scale})">'
        f"{word_elements(text)}</g>"
    )
    width = 117 + (WORD_WIDTH + WORD_STROKE / 2) * scale + 4
    return svg(f"0 20 {width:.1f} 61", body, "Tawam")


def icon_svg(small=False):
    # App icon: white mark on Tawam blue, rounded square. Mark is ~52% of the icon wide;
    # the small variant (16 and 32 px) draws it at ~73% so the dots survive downscaling.
    scale = 8.2 if small else 5.8
    offset = 512 - 50 * scale
    return svg(
        "0 0 1024 1024",
        f'<rect width="1024" height="1024" rx="230" fill="{BLUE}"/>'
        f'<g transform="translate({offset} {offset}) scale({scale})">'
        f"{mark_elements(WHITE, WHITE, MINT)}</g>",
        "Tawam",
    )


def symbolic_svg():
    # 16px monochrome icon for GNOME (tinted by the shell).
    return svg(
        "0 0 100 100", mark_elements("#000", "#000", "#000"), "Tawam symbolic"
    )


def circle_path(x, y, r):
    return f"M{x - r},{y} a{r},{r} 0 1,0 {2 * r},0 a{r},{r} 0 1,0 {-2 * r},0 Z"


def android_vector(bowl, dot1, dot2, size_dp=108, scale=0.6):
    # Adaptive icon foreground: 108dp canvas, keep the mark inside the 66dp safe zone
    # (scale 0.6). The status-bar icon uses the whole canvas.
    offset = 54 - 50 * scale
    (x1, y1), (x2, y2) = DOTS
    return f"""<?xml version="1.0" encoding="utf-8"?>
<!-- Generated by scripts/brand.py. Don't edit; change the script and run `just brand`. -->
<vector xmlns:android="http://schemas.android.com/apk/res/android"
    android:width="{size_dp}dp"
    android:height="{size_dp}dp"
    android:viewportWidth="108"
    android:viewportHeight="108">
    <group
        android:scaleX="{scale}"
        android:scaleY="{scale}"
        android:translateX="{offset}"
        android:translateY="{offset}">
        <path
            android:pathData="{BOWL}"
            android:strokeColor="{bowl}"
            android:strokeWidth="{BOWL_WIDTH}"
            android:strokeLineCap="round" />
        <path android:fillColor="{dot1}" android:pathData="{circle_path(x1, y1, DOT_R)}" />
        <path android:fillColor="{dot2}" android:pathData="{circle_path(x2, y2, DOT_R)}" />
    </group>
</vector>
"""


def android_splash_avd():
    # Android 12+ launch screen: the intro animation (bowl draws in, then each dot pops
    # in) as an animated vector. Mirrors TawamMark's intro in the Flutter app. The system
    # caps launch-screen animations at 1000 ms; this one runs 850 ms.
    scale = 0.6
    offset = 54 - 50 * scale
    (x1, y1), (x2, y2) = DOTS

    def dot(name, x, y, color):
        return f"""            <group
                android:name="{name}"
                android:pivotX="{x}"
                android:pivotY="{y}"
                android:scaleX="0"
                android:scaleY="0">
                <path android:fillColor="{color}" android:pathData="{circle_path(x, y, DOT_R)}" />
            </group>"""

    def pop(name, delay):
        anims = "".join(
            f"""
                <objectAnimator
                    android:propertyName="{prop}"
                    android:startOffset="{delay}"
                    android:duration="300"
                    android:valueFrom="0"
                    android:valueTo="1"
                    android:interpolator="@android:anim/overshoot_interpolator" />"""
            for prop in ("scaleX", "scaleY")
        )
        return f"""    <target android:name="{name}">
        <aapt:attr name="android:animation">
            <set>{anims}
            </set>
        </aapt:attr>
    </target>"""

    return f"""<?xml version="1.0" encoding="utf-8"?>
<!-- Generated by scripts/brand.py. Don't edit; change the script and run `just brand`. -->
<animated-vector xmlns:android="http://schemas.android.com/apk/res/android"
    xmlns:aapt="http://schemas.android.com/aapt">
    <aapt:attr name="android:drawable">
        <vector
            android:width="108dp"
            android:height="108dp"
            android:viewportWidth="108"
            android:viewportHeight="108">
            <group
                android:scaleX="{scale}"
                android:scaleY="{scale}"
                android:translateX="{offset}"
                android:translateY="{offset}">
            <path
                android:name="bowl"
                android:pathData="{BOWL}"
                android:strokeColor="{WHITE}"
                android:strokeWidth="{BOWL_WIDTH}"
                android:strokeLineCap="round"
                android:trimPathEnd="0" />
{dot("dot1", x1, y1, WHITE)}
{dot("dot2", x2, y2, MINT)}
            </group>
        </vector>
    </aapt:attr>
    <target android:name="bowl">
        <aapt:attr name="android:animation">
            <objectAnimator
                android:propertyName="trimPathEnd"
                android:duration="500"
                android:valueFrom="0"
                android:valueTo="1"
                android:interpolator="@android:interpolator/fast_out_slow_in" />
        </aapt:attr>
    </target>
{pop("dot1", 400)}
{pop("dot2", 550)}
</animated-vector>
"""


# Android 10 and 11 launch screen: static mark on blue (no system splash API there).
ANDROID_LAUNCH_BACKGROUND = """<?xml version="1.0" encoding="utf-8"?>
<!-- Generated by scripts/brand.py. -->
<layer-list xmlns:android="http://schemas.android.com/apk/res/android">
    <item android:drawable="@color/ic_launcher_background" />
    <item
        android:width="216dp"
        android:height="216dp"
        android:gravity="center"
        android:drawable="@drawable/ic_launcher_foreground" />
</layer-list>
"""


ANDROID_ADAPTIVE = """<?xml version="1.0" encoding="utf-8"?>
<!-- Generated by scripts/brand.py. -->
<adaptive-icon xmlns:android="http://schemas.android.com/apk/res/android">
    <background android:drawable="@color/ic_launcher_background" />
    <foreground android:drawable="@drawable/ic_launcher_foreground" />
    <monochrome android:drawable="@drawable/ic_launcher_monochrome" />
</adaptive-icon>
"""

ANDROID_COLORS = f"""<?xml version="1.0" encoding="utf-8"?>
<!-- Generated by scripts/brand.py. -->
<resources>
    <color name="ic_launcher_background">{BLUE}</color>
</resources>
"""


def write(path, text):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)
    print(f"  {path.relative_to(ROOT)}")


def png(src, dst, size):
    dst.parent.mkdir(parents=True, exist_ok=True)
    subprocess.run(
        ["convert", "-background", "none", "-density", "600", str(src),
         "-resize", f"{size}x{size}",
         # No timestamps or other metadata, so unchanged art gives byte-identical files.
         "-strip", "-define", "png:exclude-chunks=date,time",
         f"PNG32:{dst}"],
        check=True,
    )
    print(f"  {dst.relative_to(ROOT)}")


def write_ios_icons():
    # Square, no rounded corners: iOS applies its own mask. Transparent corners
    # of the Android/desktop icon are filled with Tawam blue.
    dest = ROOT / "app/ios/Runner/Assets.xcassets/AppIcon.appiconset"
    if not dest.is_dir():
        print("  (no iOS runner yet; skip)")
        return
    master = ROOT / "brand/png/icon-1024.png"
    sizes = {
        "Icon-App-20x20@1x.png": 20,
        "Icon-App-20x20@2x.png": 40,
        "Icon-App-20x20@3x.png": 60,
        "Icon-App-29x29@1x.png": 29,
        "Icon-App-29x29@2x.png": 58,
        "Icon-App-29x29@3x.png": 87,
        "Icon-App-40x40@1x.png": 40,
        "Icon-App-40x40@2x.png": 80,
        "Icon-App-40x40@3x.png": 120,
        "Icon-App-60x60@2x.png": 120,
        "Icon-App-60x60@3x.png": 180,
        "Icon-App-76x76@1x.png": 76,
        "Icon-App-76x76@2x.png": 152,
        "Icon-App-83.5x83.5@2x.png": 167,
        "Icon-App-1024x1024@1x.png": 1024,
    }
    try:
        from PIL import Image
    except ImportError:
        Image = None
    if Image is not None and master.is_file():
        src = Image.open(master).convert("RGBA")
        bg = Image.new("RGBA", src.size, BLUE)
        bg.alpha_composite(src)
        rgb = bg.convert("RGB")
        for name, size in sizes.items():
            out = dest / name
            rgb.resize((size, size), Image.Resampling.LANCZOS).save(out, "PNG")
            print(f"  {out.relative_to(ROOT)}")
        return
    if shutil.which("convert") and master.is_file():
        for name, size in sizes.items():
            out = dest / name
            subprocess.run(
                ["convert", str(master), "-background", BLUE, "-alpha", "remove",
                 "-alpha", "off", "-resize", f"{size}x{size}", str(out)],
                check=True,
            )
            print(f"  {out.relative_to(ROOT)}")
        return
    print("  Pillow or ImageMagick needed for iOS icons; skipping.")


def write_macos_icons():
    dest = ROOT / "app/macos/Runner/Assets.xcassets/AppIcon.appiconset"
    if not dest.is_dir():
        print("  (no Mac runner yet; skip)")
        return
    master = ROOT / "brand/png/icon-1024.png"
    sizes = {
        "app_icon_16.png": 16,
        "app_icon_32.png": 32,
        "app_icon_64.png": 64,
        "app_icon_128.png": 128,
        "app_icon_256.png": 256,
        "app_icon_512.png": 512,
        "app_icon_1024.png": 1024,
    }
    try:
        from PIL import Image
    except ImportError:
        Image = None
    src_png = ROOT / "app/assets/brand/icon-256.png"
    if Image is not None and master.is_file():
        src = Image.open(master).convert("RGBA")
        for name, size in sizes.items():
            out = dest / name
            src.resize((size, size), Image.Resampling.LANCZOS).save(out, "PNG")
            print(f"  {out.relative_to(ROOT)}")
        return
    if shutil.which("convert") and (master.is_file() or src_png.is_file()):
        src = master if master.is_file() else src_png
        for name, size in sizes.items():
            out = dest / name
            subprocess.run(
                ["convert", str(src), "-resize", f"{size}x{size}", str(out)],
                check=True,
            )
            print(f"  {out.relative_to(ROOT)}")
        return
    print("  Pillow or ImageMagick needed for Mac icons; skipping.")


def main():
    brand = ROOT / "brand"
    print("Master SVGs")
    write(brand / "mark.svg", mark_svg(BLUE, BLUE, MINT_DEEP))
    write(brand / "mark-dark.svg", mark_svg(SKY, SKY, MINT))
    write(brand / "mark-mono.svg", mark_svg(INK, INK, INK))
    write(brand / "wordmark.svg", word_svg(INK))
    write(brand / "wordmark-dark.svg", word_svg(WHITE))
    write(brand / "logo.svg", logo_svg(BLUE, BLUE, MINT_DEEP, INK))
    write(brand / "logo-dark.svg", logo_svg(SKY, SKY, MINT, WHITE))
    write(brand / "icon.svg", icon_svg())

    print("Android launcher icon and launch screen")
    res = ROOT / "app/android/app/src/main/res"
    write(res / "drawable/ic_launcher_foreground.xml", android_vector(WHITE, WHITE, MINT))
    write(res / "drawable/ic_launcher_monochrome.xml", android_vector(WHITE, WHITE, WHITE))
    # Notification (status bar) icon: white silhouette, the system tints it.
    write(res / "drawable/ic_stat_tawam.xml", android_vector(WHITE, WHITE, WHITE, 24, 1.0))
    write(res / "mipmap-anydpi-v26/ic_launcher.xml", ANDROID_ADAPTIVE)
    write(res / "values/ic_launcher_colors.xml", ANDROID_COLORS)
    write(res / "drawable/splash_icon_animated.xml", android_splash_avd())
    write(res / "drawable/launch_background.xml", ANDROID_LAUNCH_BACKGROUND)
    write(res / "drawable-v21/launch_background.xml", ANDROID_LAUNCH_BACKGROUND)

    print("Linux icons")
    icons = ROOT / "packaging/flatpak/icons"
    write(icons / "scalable" / f"{APP_ID}.svg", icon_svg())
    write(icons / "symbolic" / f"{APP_ID}-symbolic.svg", symbolic_svg())

    if shutil.which("convert") is None:
        print("ImageMagick `convert` not found; skipping PNG export.")
        print("iOS icons")
        write_ios_icons()
        print("Mac icons")
        write_macos_icons()
        return
    print("PNG exports")
    write(brand / "icon-small.svg", icon_svg(small=True))
    for size in (16, 32, 48, 64, 128, 256, 512):
        src = brand / ("icon-small.svg" if size <= 32 else "icon.svg")
        png(src, icons / f"{size}x{size}" / f"{APP_ID}.png", size)
    png(brand / "icon.svg", brand / "png/icon-1024.png", 1024)
    png(brand / "icon.svg", brand / "png/icon-512.png", 512)
    png(brand / "logo.svg", brand / "png/logo-1200.png", 1200)
    png(brand / "logo-dark.svg", brand / "png/logo-dark-1200.png", 1200)
    png(brand / "icon.svg", ROOT / "app/assets/brand/icon-256.png", 256)

    print("iOS icons")
    write_ios_icons()

    print("Mac icons")
    write_macos_icons()

    print("Windows icon")
    ico = ROOT / "app/windows/runner/resources/app_icon.ico"
    sizes = [icons / f"{size}x{size}" / f"{APP_ID}.png" for size in (16, 32, 48, 64, 128, 256)]
    subprocess.run(["convert", *map(str, sizes), str(ico)], check=True)
    print(f"  {ico.relative_to(ROOT)}")
    # Windows 10's Action Center takes a flat two-colour icon for a glyph and inverts it
    # to suit the theme (Tawam blue came out orange). A light top-to-bottom shade keeps
    # it a picture, drawn as it is.
    flat = ROOT / "app/assets/brand/icon-256.png"
    toast = ROOT / "app/windows/runner/resources/toast_icon.png"
    subprocess.run(
        ["convert", str(flat), "(", "-size", "256x256", "gradient:#FFFFFF-#C8C8C8", ")",
         "-compose", "Multiply", "-composite", "(", str(flat), "-alpha", "extract", ")",
         "-alpha", "off", "-compose", "CopyOpacity", "-composite", str(toast)],
        check=True,
    )
    print(f"  {toast.relative_to(ROOT)}")


if __name__ == "__main__":
    main()
