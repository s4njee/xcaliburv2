#!/usr/bin/env python3
"""Build the app icon's files from the owner's picture, assets/icons/folder-source.png.

Linux gets the folder itself. macOS 26 puts a grey tile behind any icon that isn't its own
rounded square, so the Mac gets the folder on a white one, on Apple's 1024 px grid.

Needs Pillow and NumPy. The files it writes are committed, so a build doesn't run it.
"""
from pathlib import Path

import numpy as np
from PIL import Image

ICONS = Path(__file__).resolve().parent.parent / "assets/icons"
NAME = "dev.xxplorer.Xxplorer.png"
SIZES = (16, 22, 24, 32, 48, 64, 128, 256, 512)


def around(m):
    return [np.roll(m, (y, x), (0, 1)) for y in (-1, 0, 1) for x in (-1, 0, 1)]


def cut_out():
    """The folder without the dark line that its old background left along the edge."""
    picture = Image.open(ICONS / "folder-source.png").convert("RGBA")
    left, top, right, bottom = picture.getbbox()
    a = np.array(picture.crop((left - 10, top - 10, right + 10, bottom + 10)))
    inside = a[..., 3] > 250
    for _ in range(3):
        inside = np.logical_and.reduce(around(inside))
    # The outermost pixels take their colour from 3 px further in.
    rgb, known = a[..., :3].astype(float), inside
    for _ in range(8):
        count = np.add.reduce(around(known.astype(float)))
        total = np.add.reduce(around(rgb * known[..., None]))
        new = ~known & (count > 0)
        rgb[new] = total[new] / count[new][:, None]
        known = known | new
    a[..., :3] = rgb.round().astype("uint8")
    out = Image.fromarray(a)
    return out.crop(out.getbbox())


def folder(art, canvas, width):
    """The folder in the middle of a square, `width` of it wide."""
    w = round(canvas * width)
    h = round(w * art.height / art.width)
    # Premultiplied, so that transparent pixels don't tint the edge.
    small = art.convert("RGBa").resize((w, h), Image.LANCZOS).convert("RGBA")
    out = Image.new("RGBA", (canvas, canvas))
    out.paste(small, ((canvas - w) // 2, (canvas - h) // 2))
    return out


def mac(art):
    n = 4096
    y, x = np.mgrid[0:n, 0:n]
    u, v = (np.abs(side - n / 2 + 0.5) / (n * 412 / 1024) for side in (x, y))
    tile = Image.fromarray(((u**5 + v**5 <= 1) * 255).astype("uint8"))
    shade = np.interp(np.arange(1024), (100, 924), (255, 238))
    rgb = np.repeat(np.repeat(shade[:, None, None], 1024, 1), 3, 2)
    rgb[..., 2] = np.minimum(255, rgb[..., 2] + 3)
    alpha = np.array(tile.resize((1024, 1024), Image.LANCZOS))
    out = Image.fromarray(np.dstack([rgb.round().astype("uint8"), alpha]))
    out.alpha_composite(folder(art, 1024, 0.60))
    return out


if __name__ == "__main__":
    art = cut_out()
    for size in SIZES:
        width = 1 if size < 48 else 0.94
        folder(art, size, width).save(ICONS / f"hicolor/{size}x{size}/apps/{NAME}", optimize=True)
    (ICONS / "macos").mkdir(exist_ok=True)
    mac(art).save(ICONS / "macos" / NAME, optimize=True)
