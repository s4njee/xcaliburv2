#!/usr/bin/env python3
"""contact.py DIR OUT [cols] — tile every PNG in DIR on the app's dark ground, labelled."""
import sys, pathlib
from PIL import Image, ImageDraw

d, out = pathlib.Path(sys.argv[1]), sys.argv[2]
cols = int(sys.argv[3]) if len(sys.argv) > 3 else 8
files = sorted(d.glob("*.png"))
cell, lab = 200, 22
rows = (len(files) + cols - 1) // cols
sheet = Image.new("RGB", (cols * cell, rows * (cell + lab)), (10, 10, 10))
dr = ImageDraw.Draw(sheet)
for i, f in enumerate(files):
    im = Image.open(f).convert("RGBA")
    im.thumbnail((cell - 16, cell - 16), Image.LANCZOS)
    x, y = (i % cols) * cell, (i // cols) * (cell + lab)
    sheet.paste(im, (x + (cell - im.width) // 2, y + (cell - im.height) // 2), im)
    dr.text((x + 6, y + cell + 4), f.stem[:30], fill=(160, 160, 160))
sheet.save(out)
