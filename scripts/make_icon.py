#!/usr/bin/env python3
"""make_icon.py - draw the app icon: a knob with six positions, three stock and three HXtra's.

Writes crates/hxs-gui/assets/icon.ico (for the executable and the installer) and icon.rgba
(64x64 raw pixels for the window).
"""
import math
import struct
import zlib
from pathlib import Path

OUT = Path(__file__).resolve().parent.parent / "crates" / "hxs-gui" / "assets"
SIZES = (16, 24, 32, 48, 64, 128, 256)
SAMPLES = 4

BACKGROUND, STOCK, HXTRA, KNOB = (30, 32, 38), (92, 98, 112), (45, 200, 190), (232, 234, 240)
# The six positions, in degrees clockwise from the top; the pointer is on the first of HXtra's.
POSITIONS = (-125, -75, -25, 25, 75, 125)
POINTER = 45


def polar(angle, radius):
    return 0.5 + radius * math.sin(math.radians(angle)), 0.5 - radius * math.cos(math.radians(angle))


def near(x, y, a, b, reach):
    """Whether (x, y) is within `reach` of the segment from a to b."""
    dx, dy = b[0] - a[0], b[1] - a[1]
    t = max(0, min(1, ((x - a[0]) * dx + (y - a[1]) * dy) / (dx * dx + dy * dy))) if dx or dy else 0
    return math.hypot(x - a[0] - t * dx, y - a[1] - t * dy) <= reach


def color_at(x, y, small):
    """The color at a point of the unit square; `small` sizes get heavier dots and pointer."""
    dot, knob, pointer = (0.062, 0.22, 0.05) if small else (0.042, 0.23, 0.0325)
    if near(x, y, (0.5, 0.5), polar(POINTER, 0.19), pointer):
        return BACKGROUND
    if math.hypot(x - 0.5, y - 0.5) <= knob:
        return KNOB
    for angle in POSITIONS:
        if math.hypot(x - polar(angle, 0.36)[0], y - polar(angle, 0.36)[1]) <= dot:
            return STOCK if angle < 0 else HXTRA
    corner = 0.02 + 0.22
    inside = math.hypot(max(corner - x, 0, x - (1 - corner)), max(corner - y, 0, y - (1 - corner))) <= 0.22
    return BACKGROUND if inside else None


def pixels(size):
    """Straight-alpha RGBA rows, top to bottom."""
    out = bytearray()
    for py in range(size):
        for px in range(size):
            hits = [
                c
                for sy in range(SAMPLES)
                for sx in range(SAMPLES)
                if (c := color_at((px + (sx + 0.5) / SAMPLES) / size, (py + (sy + 0.5) / SAMPLES) / size, size <= 32))
            ]
            channels = [round(sum(c[i] for c in hits) / len(hits)) if hits else 0 for i in range(3)]
            out += bytes([*channels, round(255 * len(hits) / SAMPLES**2)])
    return bytes(out)


def png(size, rgba):
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    rows = b"".join(b"\0" + rgba[y * size * 4 : (y + 1) * size * 4] for y in range(size))
    header = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(rows, 9)) + chunk(b"IEND", b"")


def ico(images):
    offset = 6 + 16 * len(images)
    entries, data = b"", b""
    for size, image in images:
        entries += struct.pack("<BBBBHHII", size % 256, size % 256, 0, 0, 1, 32, len(image), offset + len(data))
        data += image
    return struct.pack("<HHH", 0, 1, len(images)) + entries + data


def main():
    OUT.mkdir(parents=True, exist_ok=True)
    (OUT / "icon.ico").write_bytes(ico([(s, png(s, pixels(s))) for s in SIZES]))
    (OUT / "icon.rgba").write_bytes(pixels(64))


if __name__ == "__main__":
    main()
