"""Draws the macOS app icon: a blue rounded square with three messages in a queue.

    python3 -I tools/make_icon.py
        Writes assets/macos/AppIcon.icns (with sips and iconutil, which come with macOS).

Pure Python (no imaging library): each pixel's coverage of each shape is worked out from its
distance to the shape's edge, which gives smooth edges without supersampling.
"""

import os
import shutil
import struct
import subprocess
import sys
import tempfile
import zlib

SIZE = 1024
# Apple's grid: the body is 824 px of the 1024 canvas, with a corner radius of about 185 px.
BODY = (100, 100, 924, 924)
BODY_RADIUS = 185
TOP = (0x3B, 0x8B, 0xF0)
BOTTOM = (0x16, 0x4A, 0xA8)
# Three messages, the front one opaque.
CARDS = [
    ((262, 318, 762, 418), 0.55),
    ((262, 462, 762, 562), 0.78),
    ((262, 606, 762, 706), 1.0),
]
CARD_RADIUS = 34
# A line of text on each message, in the background colour.
LINE = (318, 0, 600, 0)
LINE_HEIGHT = 22


def rounded_rect_coverage(x, y, rect, radius):
    """How much of the pixel at (x, y) (its centre at +0.5) the rounded rectangle covers."""
    x0, y0, x1, y1 = rect
    px, py = x + 0.5, y + 0.5
    # Signed distance to a rounded rectangle.
    cx, cy = (x0 + x1) / 2, (y0 + y1) / 2
    hw, hh = (x1 - x0) / 2 - radius, (y1 - y0) / 2 - radius
    dx, dy = abs(px - cx) - hw, abs(py - cy) - hh
    outside = (max(dx, 0) ** 2 + max(dy, 0) ** 2) ** 0.5
    inside = min(max(dx, dy), 0)
    d = outside + inside - radius
    return min(max(0.5 - d, 0.0), 1.0)


def blend(base, color, alpha):
    return tuple(b + (c - b) * alpha for b, c in zip(base, color))


def draw():
    rows = []
    for y in range(SIZE):
        t = min(max((y - BODY[1]) / (BODY[3] - BODY[1]), 0.0), 1.0)
        background = tuple(a + (b - a) * t for a, b in zip(TOP, BOTTOM))
        row = bytearray([0])  # PNG filter: none
        for x in range(SIZE):
            body = rounded_rect_coverage(x, y, BODY, BODY_RADIUS)
            if body == 0.0:
                row += b"\0\0\0\0"
                continue
            color = background
            for (x0, y0, x1, y1), opacity in CARDS:
                if y0 - 2 <= y <= y1 + 2 and x0 - 2 <= x <= x1 + 2:
                    c = rounded_rect_coverage(x, y, (x0, y0, x1, y1), CARD_RADIUS)
                    color = blend(color, (255, 255, 255), c * opacity)
                    mid = (y0 + y1) / 2
                    line = (LINE[0], mid - LINE_HEIGHT / 2, LINE[2], mid + LINE_HEIGHT / 2)
                    lc = rounded_rect_coverage(x, y, line, LINE_HEIGHT / 2)
                    if lc:
                        color = blend(color, background, lc * 0.55 * opacity)
            row += bytes(round(v) for v in color) + bytes([round(body * 255)])
        rows.append(bytes(row))
    return b"".join(rows)


def png(width, height, rgba):
    def chunk(kind, data):
        body = kind + data
        return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body))

    header = struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", header)
        + chunk(b"IDAT", zlib.compress(rgba, 9))
        + chunk(b"IEND", b"")
    )


def main():
    root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    out = os.path.join(root, "assets", "macos", "AppIcon.icns")
    work = tempfile.mkdtemp()
    try:
        master = os.path.join(work, "icon.png")
        with open(master, "wb") as f:
            f.write(png(SIZE, SIZE, draw()))
        iconset = os.path.join(work, "AppIcon.iconset")
        os.mkdir(iconset)
        for size in (16, 32, 128, 256, 512):
            for scale in (1, 2):
                px = size * scale
                name = "icon_%dx%d%s.png" % (size, size, "@2x" if scale == 2 else "")
                subprocess.run(
                    ["sips", "-z", str(px), str(px), master, "--out", os.path.join(iconset, name)],
                    check=True,
                    stdout=subprocess.DEVNULL,
                )
        subprocess.run(["iconutil", "-c", "icns", iconset, "-o", out], check=True)
        if "--png" in sys.argv[1:]:
            shutil.copy(master, os.path.join(root, "assets", "macos", "icon-preview.png"))
    finally:
        shutil.rmtree(work)
    print(out)


if __name__ == "__main__":
    main()
