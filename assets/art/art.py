#!/usr/bin/env python3
"""Draws the icon and the banners of the README. Needs Inkscape.

Text becomes outlines, so the banners look the same without the fonts.
Run it from anywhere: assets/art/art.py
"""
import math
import os
import re
import shutil
import subprocess
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
FONTS = HERE.parents[1] / "crates/featherite/assets/fonts"

# The feather stands upright around 0,0 here. Its vanes are cut into facets
# with gaps between them, and the gap in the middle is the shaft.
FACETS = [
    ([(-3, -114), (-24, -84), (-37, -44), (-3, -12)], "#ffffff"),
    ([(-3, -3), (-42, -40), (-47, 0), (-3, 32)], "#dce9ff"),
    ([(-3, 41), (-47, 9), (-38, 42), (-3, 64)], "#b9d2ff"),
    ([(3, -114), (20, -82), (30, -52), (3, -28)], "#dce9ff"),
    ([(3, -19), (34, -46), (38, -12), (3, 16)], "#b9d2ff"),
    ([(3, 25), (39, -4), (33, 38), (3, 64)], "#94b9fb"),
]
QUILL = ([(-4, 70), (4, 70), (3, 116), (-3, 116)], "#ffffff")
TILE = "#2a63d4"
TILE_LIGHT = "#3f7df0"
TURN = 36


def points(list_of_points):
    return " ".join(f"{x:g},{y:g}" for x, y in list_of_points)


def turned(shape):
    a = math.radians(TURN)
    return [(round(x * math.cos(a) - y * math.sin(a), 1), round(x * math.sin(a) + y * math.cos(a), 1)) for x, y in shape]


def mark(x, y, scale, opacity=1):
    shapes = "".join(
        f'<polygon points="{points(turned(p))}" fill="{c}"/>' for p, c in [*FACETS, QUILL]
    )
    return f'<g transform="translate({x:g} {y:g}) scale({scale:g})" opacity="{opacity}">{shapes}</g>'


def hexagon(x, y, r):
    angles = [math.radians(60 * i - 90) for i in range(6)]
    return [(x + r * math.cos(a), y + r * math.sin(a)) for a in angles]


def svg(width, height, label, body):
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" '
        f'viewBox="0 0 {width} {height}" role="img" aria-label="{label}">\n{body}\n</svg>\n'
    )


def crystal(x, y, r):
    """The tile: a hexagon with one lit half."""
    corners = hexagon(x, y, r)
    line = f'stroke-width="{r * 0.2:g}" stroke-linejoin="round"'
    side = r * 1.2
    return (
        f'<clipPath id="lit"><rect x="{x - side:g}" y="{y - side:g}" width="{side:g}" height="{2 * side:g}"/></clipPath>'
        f'<polygon points="{points(corners)}" fill="{TILE}" stroke="{TILE}" {line}/>'
        f'<polygon points="{points(corners)}" fill="{TILE_LIGHT}" stroke="{TILE_LIGHT}" {line} clip-path="url(#lit)"/>'
    )


def icon():
    return svg(256, 256, "Featherite", crystal(128, 128, 114) + "\n" + mark(126, 128, 0.98))


def inkscape(*args):
    with tempfile.TemporaryDirectory() as folder:
        # The AppImage of Inkscape has its own font settings, but it always
        # looks into the data folder of the user.
        shutil.copytree(FONTS, Path(folder) / "fonts")
        env = dict(os.environ, XDG_DATA_HOME=folder)
        subprocess.run(["inkscape", *args], check=True, env=env, capture_output=True, timeout=60)


def text(x, y, size, words, color, strong=False):
    weight = "500" if strong else "400"
    return (
        f'<text x="{x}" y="{y}" font-family="Inter" font-weight="{weight}" font-size="{size}" '
        f'letter-spacing="{-0.015 * size:g}" fill="{color}">{words}</text>'
    )


def wing(x, y, scale, blues):
    """The feather as a large pattern that runs out of the banner."""
    shapes = "".join(f'<polygon points="{points(turned(p))}" fill="{c}"/>' for (p, _), c in zip(FACETS, blues))
    return f'<g transform="translate({x:g} {y:g}) scale({scale:g})">{shapes}</g>'


BLUES = ["#4f90f8", "#3f7df0", "#2a63d4", "#3772e4", "#2a63d4", "#1f4fa8"]


def banner(height, label, body):
    frame = f'<clipPath id="frame"><rect width="1280" height="{height}" rx="14"/></clipPath>'
    back = f'<rect width="1280" height="{height}" fill="#1c1c1e"/>'
    return svg(1280, height, label, f'{frame}<g clip-path="url(#frame)">{back}{body}</g>')


def title():
    body = wing(1090, 205, 2.7, BLUES)
    body += f'<g transform="translate(64 88) scale(.72)">{crystal(128, 128, 114)}{mark(126, 128, 0.98)}</g>'
    body += text(284, 190, 96, "Featherite", "#ffffff", strong=True)
    body += text(288, 246, 30, "A light and fast Java IDE for Minecraft plugins", "#b6b6bb")
    return banner(360, "Featherite, a light and fast Java IDE for Minecraft plugins", body)


def section(words, x, y):
    """Every section shows another part of the same feather."""
    return banner(104, words, wing(x, y, 2.6, BLUES) + text(40, 66, 40, words, "#ffffff", strong=True))


SECTIONS = {
    "write": ("Write code", 1090, 190),
    "run": ("Build, run and debug", 1150, 60),
    "ai": ("Made to be driven by an AI", 1130, -40),
    "start": ("Get started", 1080, 110),
}


def outlined(name, text):
    """Saves a banner with its text turned into shapes."""
    with tempfile.TemporaryDirectory() as folder:
        source = Path(folder) / "source.svg"
        source.write_text(text)
        target = HERE / name
        inkscape(str(source), "--export-plain-svg", "--export-text-to-path", f"--export-filename={target}")
    made = target.read_text()
    if "<text" in made:
        raise SystemExit(f"{name} still has text in it")
    # Inkscape drops the description for screen readers.
    if "aria-label" not in made:
        label = re.search(r'aria-label="[^"]*"', text).group()
        made = made.replace("<svg", f'<svg role="img" {label}', 1)
    target.write_text(made)


def write(name, text):
    path = HERE / name
    path.write_text(text)
    return path


if __name__ == "__main__":
    source = write("icon.svg", icon())
    inkscape(str(source), "--export-type=png", "-w", "256", f"--export-filename={HERE / 'icon.png'}")
    outlined("banner.svg", title())
    for name, (words, x, y) in SECTIONS.items():
        outlined(f"{name}.svg", section(words, x, y))
