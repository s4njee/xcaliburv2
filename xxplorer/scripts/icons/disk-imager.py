#!/usr/bin/env python3
"""Draw Disk Imager's icon, on the same tile as Disk Usage's: a disc on its way to a USB stick.

Needs only Python. The files it writes are committed, so a build doesn't run it.
"""
import math
import struct
import zlib
from pathlib import Path

ICONS = Path(__file__).resolve().parents[2] / "assets/icons/hicolor"
NAME = "apps/dev.xxplorer.DiskImager.png"
SIZES = (16, 22, 24, 32, 48, 64, 128, 256, 512)
TILE, BLUE, PALE, ORANGE, METAL = (
    (28, 28, 34), (78, 121, 167), (160, 192, 224), (242, 142, 43), (200, 204, 212))


def box(x, y, left, top, right, bottom, radius):
    """How far (x, y) is outside a rounded rectangle; negative inside."""
    dx = abs(x - (left + right) / 2) - (right - left) / 2 + radius
    dy = abs(y - (top + bottom) / 2) - (bottom - top) / 2 + radius
    return math.hypot(max(dx, 0), max(dy, 0)) + min(max(dx, dy), 0) - radius


def colour(x, y):
    """The picture on a 256-unit square; None where it is clear."""
    if box(x, y, 12, 12, 244, 244, 52) > 0:
        return None
    # The stick, over the disc with a gap around it.
    if box(x, y, 150, 128, 222, 224, 12) <= 0:
        return ORANGE
    if box(x, y, 164, 92, 208, 132, 4) <= 0:
        holes = 104 <= y <= 116 and (172 <= x <= 181 or 191 <= x <= 200)
        return TILE if holes else METAL
    if min(box(x, y, 150, 128, 222, 224, 12), box(x, y, 164, 92, 208, 132, 4)) <= 10:
        return TILE
    r = math.hypot(x - 112, y - 112)
    if r <= 13 or r > 78:
        return TILE
    return PALE if r <= 30 else BLUE


def png(size):
    n = max(4, math.ceil(256 / size))
    rows = bytearray()
    for py in range(size):
        rows.append(0)
        for px in range(size):
            spots = [colour((px + (i + .5) / n) * 256 / size, (py + (j + .5) / n) * 256 / size)
                     for i in range(n) for j in range(n)]
            seen = [c for c in spots if c]
            mean = [round(sum(c[k] for c in seen) / len(seen)) for k in range(3)] if seen else [0] * 3
            rows += bytes((*mean, round(255 * len(seen) / len(spots))))

    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    head = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", head)
            + chunk(b"IDAT", zlib.compress(bytes(rows), 9)) + chunk(b"IEND", b""))


for size in SIZES:
    path = ICONS / f"{size}x{size}" / NAME
    path.write_bytes(png(size))
