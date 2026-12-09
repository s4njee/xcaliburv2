#!/usr/bin/env python3
"""normalize.py SRC_DIR OUT_DIR — trim each RGBA icon to its visible pixels, centre it on a square
canvas with equal padding, and write OUT_DIR/<size>/<name>.png for each size."""
import sys, pathlib
from PIL import Image

SIZES = [512, 256, 128, 64, 32]
FILL = 0.88  # longest side of the icon as a fraction of the canvas

src, out = pathlib.Path(sys.argv[1]), pathlib.Path(sys.argv[2])
for f in sorted(src.glob("*.png")):
    im = Image.open(f).convert("RGBA")
    alpha = im.getchannel("A").point(lambda a: 255 if a > 12 else 0)
    box = alpha.getbbox()
    if not box:
        print(f"empty: {f.name}")
        continue
    im = im.crop(box)
    side = round(max(im.size) / FILL)
    canvas = Image.new("RGBA", (side, side), (0, 0, 0, 0))
    canvas.paste(im, ((side - im.width) // 2, (side - im.height) // 2))
    for s in SIZES:
        d = out / str(s)
        d.mkdir(parents=True, exist_ok=True)
        canvas.resize((s, s), Image.LANCZOS).save(d / f.name, optimize=True)
print("done")
