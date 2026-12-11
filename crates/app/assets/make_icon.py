#!/usr/bin/env python3
"""Draws the nella window icon: a light 木 on a dark rounded square.

Standard library only (no Pillow). Run from anywhere:

    python3 crates/app/assets/make_icon.py [SIZE]      # default 256 -> icon.png

The character is built from four round-capped strokes, so no font is needed.
Colors are the Night Market theme's (`crates/app/themes/night-market.json`):
background `#252a36`, foreground `#e3dfd9`.
"""

import math
import struct
import sys
import zlib
from pathlib import Path

BACKGROUND = (0x25, 0x2A, 0x36)
STROKE = (0xE3, 0xDF, 0xD9)

# Everything below is in unit coordinates (0..1, y down).
MARGIN = 0.04  # transparent border around the square
RADIUS = 0.22  # corner radius of the square
WIDTH = 0.075  # stroke width
STROKES = [
    ((0.24, 0.38), (0.76, 0.38)),  # horizontal bar
    ((0.50, 0.20), (0.50, 0.80)),  # vertical bar
    ((0.50, 0.47), (0.27, 0.74)),  # left diagonal
    ((0.50, 0.47), (0.73, 0.74)),  # right diagonal
]
SAMPLES = 4  # SAMPLES x SAMPLES samples per pixel for smooth edges


def in_square(x, y):
    lo, hi = MARGIN, 1.0 - MARGIN
    # Distance from the centre of the rounded square's inner rectangle.
    cx = min(max(x, lo + RADIUS), hi - RADIUS)
    cy = min(max(y, lo + RADIUS), hi - RADIUS)
    return lo <= x <= hi and lo <= y <= hi and math.hypot(x - cx, y - cy) <= RADIUS


def segment_distance(x, y, a, b):
    ax, ay = a
    bx, by = b
    dx, dy = bx - ax, by - ay
    t = ((x - ax) * dx + (y - ay) * dy) / (dx * dx + dy * dy)
    t = min(max(t, 0.0), 1.0)
    return math.hypot(x - (ax + t * dx), y - (ay + t * dy))


def in_stroke(x, y):
    half = WIDTH / 2
    return any(segment_distance(x, y, a, b) <= half for a, b in STROKES)


def render(size):
    rows = []
    n = SAMPLES * SAMPLES
    for py in range(size):
        row = bytearray()
        for px in range(size):
            square = stroke = 0
            for sy in range(SAMPLES):
                for sx in range(SAMPLES):
                    x = (px + (sx + 0.5) / SAMPLES) / size
                    y = (py + (sy + 0.5) / SAMPLES) / size
                    if in_square(x, y):
                        if in_stroke(x, y):
                            stroke += 1
                        else:
                            square += 1
            covered = square + stroke
            if covered == 0:
                row += bytes((0, 0, 0, 0))
                continue
            color = [
                round((BACKGROUND[i] * square + STROKE[i] * stroke) / covered)
                for i in range(3)
            ]
            row += bytes((*color, round(255 * covered / n)))
        rows.append(bytes(row))
    return rows


def png(size, rows):
    def chunk(kind, data):
        body = kind + data
        return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body))

    raw = b"".join(b"\x00" + row for row in rows)  # filter type 0 per row
    header = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)  # 8-bit RGBA
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", header)
        + chunk(b"IDAT", zlib.compress(raw, 9))
        + chunk(b"IEND", b"")
    )


if __name__ == "__main__":
    size = int(sys.argv[1]) if len(sys.argv) > 1 else 256
    out = Path(__file__).with_name("icon.png")
    out.write_bytes(png(size, render(size)))
    print(f"wrote {out} ({size}x{size})")
