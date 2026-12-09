#!/usr/bin/env python3
"""Side-by-side and difference images for a design artboard vs an app screenshot.

    scripts/design/compare.py DESIGN.png APP.png OUT_PREFIX [--inset N]

APP.png is a `spectacle -a` capture of the window; `--inset` (default 10, the CSD shadow) is
cropped from each side so the result is the 1280×800 window content. Writes
OUT_PREFIX-side.png (design | app) and OUT_PREFIX-diff.png (differing pixels in magenta over a
dimmed design), and prints the share of pixels whose colour differs noticeably.
"""
import sys
from PIL import Image, ImageChops

def main(argv):
    design, app, out = argv[1], argv[2], argv[3]
    inset = int(argv[argv.index("--inset") + 1]) if "--inset" in argv else 10
    d = Image.open(design).convert("RGB")
    a = Image.open(app).convert("RGB")
    a = a.crop((inset, inset, inset + d.width, inset + d.height))
    side = Image.new("RGB", (d.width * 2 + 8, d.height), (255, 0, 255))
    side.paste(d, (0, 0))
    side.paste(a, (d.width + 8, 0))
    side.save(out + "-side.png")
    diff = ImageChops.difference(d, a).convert("L").point(lambda v: 255 if v > 24 else 0)
    base = Image.blend(d, Image.new("RGB", d.size, (0, 0, 0)), 0.6)
    base.paste(Image.new("RGB", d.size, (255, 0, 255)), mask=diff)
    base.save(out + "-diff.png")
    changed = sum(1 for v in diff.get_flattened_data() if v)
    print(f"{out}: {100 * changed / (d.width * d.height):.2f}% of pixels differ")

if __name__ == "__main__":
    main(sys.argv)
