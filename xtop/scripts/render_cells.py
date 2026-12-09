"""Render the actual ratatui fixture cell buffer for visual QA (requires Pillow).

Usage: python3 scripts/render_cells.py target/fixture-120x40.cells target/fixture-120x40.png
This is a buffer render, not evidence of a particular terminal emulator's fonts.
"""

import re
import sys
from pathlib import Path
from PIL import Image, ImageDraw, ImageFont

source, destination = map(Path, sys.argv[1:])
lines = source.read_text().splitlines()
columns, rows = map(int, lines[0].split("\t"))
font = ImageFont.truetype("/System/Library/Fonts/Menlo.ttc", 16)
cjk_font = ImageFont.truetype("/System/Library/Fonts/AppleSDGothicNeo.ttc", 18)
cell_width, cell_height = 10, 23
image = Image.new("RGB", (columns * cell_width + 24, rows * cell_height + 24), (15, 20, 27))
draw = ImageDraw.Draw(image)


def color(value, default=(219, 229, 239)):
    match = re.match(r"Rgb\((\d+), (\d+), (\d+)\)", value)
    return tuple(map(int, match.groups())) if match else default


for index, line in enumerate(lines[1:]):
    symbol, foreground, background = line.split("\t")
    x, y = 12 + index % columns * cell_width, 12 + index // columns * cell_height
    draw.rectangle((x, y, x + cell_width - 1, y + cell_height - 1), fill=color(background, (15, 20, 27)))

for index, line in enumerate(lines[1:]):
    symbol, foreground, _ = line.split("\t")
    x, y = 12 + index % columns * cell_width, 12 + index // columns * cell_height
    value = ord(symbol) if len(symbol) == 1 else 0
    foreground = color(foreground)
    # Rasterize terminal braille and block cells directly to avoid font fallback.
    if 0x2800 <= value <= 0x28FF:
        dots = value - 0x2800
        for bit, dx, dy in [(0, 2, 3), (1, 2, 8), (2, 2, 13), (3, 7, 3), (4, 7, 8), (5, 7, 13), (6, 2, 18), (7, 7, 18)]:
            if dots & (1 << bit):
                draw.ellipse((x + dx - 1, y + dy - 1, x + dx + 1, y + dy + 1), fill=foreground)
    elif 0x2581 <= value <= 0x2588:
        height = (value - 0x2580) * cell_height / 8
        draw.rectangle((x, y + cell_height - height, x + cell_width - 1, y + cell_height - 1), fill=foreground)
    else:
        glyph_font = cjk_font if 0x3000 <= value <= 0x9FFF else font
        draw.text((x, y + 1), symbol, fill=foreground, font=glyph_font)

image.save(destination)
print(destination)
