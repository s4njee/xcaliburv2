#!/usr/bin/env python3
"""Measure Main's region borders and write a same-scale PNG overlay."""

import argparse
from collections import Counter
from pathlib import Path

from PIL import Image


SIZE = (1360, 900)
BORDER = (0x26, 0x29, 0x2E)
FRAME = (0x2E, 0x32, 0x37)


def dominant(image, points):
    return Counter(image.getpixel(point) for point in points).most_common(1)[0][0]


def find_border(coordinates, color_at, color):
    hits = [coordinate for coordinate in coordinates if color_at(coordinate) == color]
    if len(hits) != 1:
        raise ValueError(f"Expected one border in {coordinates}, found {hits}")
    return hits[0]


def borders(image):
    def row(y):
        return dominant(image, ((x, y) for x in range(280, 970, 7)))

    def column(x):
        return dominant(image, ((x, y) for y in range(752, 835, 4)))

    return {
        "Window top": find_border(range(6, 16), row, FRAME),
        "Title / menu": find_border(range(57, 69), row, BORDER),
        "Menu / tabs": find_border(range(85, 98), row, BORDER),
        "Tabs / toolbar": find_border(range(115, 131), row, BORDER),
        "Toolbar / body": find_border(range(177, 192), row, BORDER),
        "List header / entries": find_border(range(207, 221), row, BORDER),
        "Body / status": find_border(range(854, 868), row, BORDER),
        "Window bottom": find_border(range(884, 896), row, FRAME),
        "Folder pane / list": find_border(range(222, 258), column, BORDER),
        "List / details pane": find_border(range(1063, 1077), column, BORDER),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("artboard", type=Path)
    parser.add_argument("capture", type=Path)
    parser.add_argument("overlay", type=Path)
    args = parser.parse_args()
    artboard = Image.open(args.artboard).convert("RGB")
    capture = Image.open(args.capture).convert("RGB")
    if artboard.size != SIZE or capture.size != SIZE:
        parser.error(f"expected two {SIZE[0]} × {SIZE[1]} images")
    Image.blend(artboard, capture, 0.5).save(args.overlay)
    expected, actual = borders(artboard), borders(capture)
    print("| Region border | Design px | xxtract px | Delta px |")
    print("|---|---:|---:|---:|")
    for region, position in expected.items():
        print(f"| {region} | {position} | {actual[region]} | {actual[region] - position:+d} |")
    return 0 if all(abs(actual[key] - value) <= 2 for key, value in expected.items()) else 1


if __name__ == "__main__":
    raise SystemExit(main())
