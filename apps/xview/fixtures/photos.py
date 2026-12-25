"""Make the photo, animation and multi-page inputs in a new directory.

Needs Pillow and heif-enc with its HEVC and AV1 encoders. The RAW files are written here, byte by
byte, since no camera is involved.
"""

import argparse
import io
import struct
import subprocess
from pathlib import Path

from PIL import Image

HERE = Path(__file__).resolve().parent


def heif(root):
    # chart.jpg is stored on its side, so the photo also needs its rotation applied.
    for ext, extra in [("heic", []), ("avif", ["-A"])]:
        command = ["heif-enc", *extra, "-q", "95", "-p", "chroma=444", "-o", root / f"chart.{ext}"]
        subprocess.run([*command, HERE / "chart.jpg"], check=True, stdout=subprocess.DEVNULL)


def animations(root):
    colors = ["#da352d", "#249c63", "#2261c4"]
    frames = [Image.new("RGB", (48, 32), color) for color in colors]
    # A mark in a corner reveals a wrong rotation or crop.
    for frame in frames:
        frame.paste("#ffffff", (0, 0, 12, 8))
    rest = {"save_all": True, "append_images": frames[1:], "duration": [50, 120, 0]}
    frames[0].save(root / "frames.gif", loop=1, optimize=False, **rest)
    frames[0].save(root / "frames.png", loop=0, **rest)
    frames[0].save(root / "frames.webp", loop=0, lossless=True, **rest)
    frames[0].save(root / "still.gif")


def pages(root):
    first = Image.open(HERE / "reference/chart.png").convert("RGB")
    second = Image.new("RGB", (60, 90), "#249c63")
    second.paste("#ffffff", (0, 0, 20, 10))
    third = Image.new("L", (50, 40), 128)
    # The second page is stored on its side, as a scanner's feeder can leave it.
    second.encoderinfo = {"tiffinfo": {274: 6}}
    for name, big in [("pages.tiff", False), ("pages-big.tiff", True)]:
        first.save(root / name, save_all=True, append_images=[second, third], big_tiff=big)


def raw(root):
    chart = Image.open(HERE / "reference/chart.png").convert("RGB").resize((320, 192), 0)
    # Stored on its side with an orientation tag, like a camera held upright.
    side = chart.transpose(Image.Transpose.ROTATE_90)
    width, height = side.size
    linear = [round(1023 * (n / 255) ** 2.2) for n in range(256)]
    pixels = side.load()
    samples = [
        # Red, green, green, blue. The camera sees half as much red and blue as green.
        linear[pixels[x, y][(x & 1) + (y & 1)]] // (1 if (x & 1) + (y & 1) == 1 else 2)
        for y in range(height)
        for x in range(width)
    ]
    mosaic = struct.pack(f"<{len(samples)}H", *samples)
    preview = io.BytesIO()
    side.resize((width // 2, height // 2)).save(preview, "JPEG", quality=95, subsampling=0)
    (root / "chart.dng").write_bytes(dng(width, height, mosaic, preview.getvalue(), 1))
    # A compression number that no camera uses. Only the preview can be shown.
    (root / "unknown.dng").write_bytes(dng(width, height, mosaic, preview.getvalue(), 60000))


def dng(width, height, mosaic, preview, compression):
    """A little-endian TIFF with the preview in the first directory and the sensor data below it."""
    matrix = [3.2406, -1.5372, -0.4986, -0.9689, 1.8758, 0.0415, 0.0557, -0.2040, 1.0570]
    rational = lambda values: [n for v in values for n in (round(v * 10000), 10000)]
    header = 8
    data_at = header
    preview_at = data_at + len(mosaic)
    main_at = preview_at + len(preview) + len(preview) % 2

    def directory(at, entries):
        table = struct.pack("<H", len(entries))
        extra_at = at + 2 + 12 * len(entries) + 4
        extra = b""
        for tag, kind, values in sorted(entries):
            code = {1: "B", 2: "s", 3: "H", 4: "I", 5: "I", 10: "i"}[kind]
            if kind == 2:
                body, count = values, len(values)
            else:
                body = struct.pack(f"<{len(values)}{code}", *values)
                count = len(values) // (2 if kind in (5, 10) else 1)
            if len(body) > 4:
                table += struct.pack("<HHII", tag, kind, count, extra_at + len(extra))
                extra += body + b"\0" * (len(body) % 2)
            else:
                table += struct.pack("<HHI", tag, kind, count) + body.ljust(4, b"\0")
        return table + struct.pack("<I", 0) + extra

    def main(sensor_at):
        return directory(main_at, [
            (254, 4, [1]), (256, 4, [width // 2]), (257, 4, [height // 2]), (258, 3, [8, 8, 8]),
            (259, 3, [7]), (262, 3, [6]), (271, 2, b"xview\0"), (272, 2, b"Synthetic\0"),
            (273, 4, [preview_at]), (274, 3, [6]), (277, 3, [3]), (278, 4, [height // 2]),
            (279, 4, [len(preview)]), (330, 4, [sensor_at]), (50706, 1, [1, 4, 0, 0]),
            (50707, 1, [1, 1, 0, 0]), (50708, 2, b"xview Synthetic\0"),
            (50721, 10, rational(matrix)), (50728, 5, rational([0.5, 1, 0.5])),
            (50778, 3, [21]),
        ])

    sensor_at = main_at + len(main(0))
    sensor = directory(sensor_at, [
        (254, 4, [0]), (256, 4, [width]), (257, 4, [height]), (258, 3, [16]),
        (259, 3, [compression]), (262, 3, [32803]), (273, 4, [data_at]), (277, 3, [1]),
        (278, 4, [height]), (279, 4, [len(mosaic)]), (33421, 3, [2, 2]), (33422, 1, [0, 1, 1, 2]),
        (50714, 3, [0]), (50717, 3, [1023]),
    ])
    body = mosaic + preview + b"\0" * (len(preview) % 2)
    return struct.pack("<2sHI", b"II", 42, main_at) + body + main(sensor_at) + sensor


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("destination", type=Path)
    out = parser.parse_args().destination.resolve()
    out.mkdir()
    heif(out)
    animations(out)
    pages(out)
    raw(out)
