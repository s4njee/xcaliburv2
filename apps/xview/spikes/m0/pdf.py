"""Exercise PDFium's page, text and partial-bitmap APIs against external baselines."""

from pathlib import Path
from statistics import median
from time import perf_counter

import pypdfium2 as pdf
from PIL import Image, ImageChops, ImageStat
from pypdfium2 import raw

from check_fixtures import ROOT


def compare(image, reference):
    with Image.open(ROOT / "reference" / reference) as expected:
        assert image.size == expected.size
        delta = ImageChops.difference(image.convert("RGB"), expected.convert("RGB"))
        error = max(ImageStat.Stat(delta).mean)
        print(f"{reference}: max channel mean absolute error {error:.3f}/255")
        assert error < 4, reference


def check():
    print("PDFium", pdf.PDFIUM_INFO)
    with pdf.PdfDocument(ROOT / "field.pdf") as doc:
        assert len(doc) == 3
        for index, expected in enumerate(
            ["Station 17 recorded 42 birds.", "Compass", ""]
        ):
            page = doc[index]
            text = page.get_textpage()
            if expected:
                assert expected in text.get_text_bounded()
            else:
                assert text.count_chars() == 0
            compare(page.render().to_pil(), f"field-{index + 1}.png")

        page = doc[1]
        assert page.get_rotation() == 90
        text = page.get_textpage()
        assert text.search("Compass").get_next() == (0, 7)
        assert text.get_text_range(0, 7) == "Compass"
        bitmap = page.render(scale=2)
        conv = bitmap.get_posconv(page)
        # A 90-degree PDF maps (x,y) in page space to (2y,2x) at this scale.
        left, bottom, right, top = text.get_charbox(0)
        for x, y in [(left, bottom), (right, top)]:
            u, v = conv.to_bitmap(x, y)
            assert abs(u - 2 * y) <= 1 and abs(v - 2 * x) <= 1
            px, py = conv.to_page(u, v)
            assert abs(px - x) < 0.51 and abs(py - y) < 0.51
        assert text.get_index((left + right) / 2, (bottom + top) / 2, 0, 0) == 0
        full = bitmap.to_pil()
        tile = page.render(scale=2, crop=(150, 210, 50, 20))
        assert (tile.width, tile.height) == (80, 260)
        patch = tile.to_pil()
        assert patch.convert("L").getextrema()[0] < 64
        assert (
            ImageChops.difference(full.crop((300, 40, 380, 300)), patch).getbbox()
            is None
        )
        print("Rotated search, selection, hit testing and 80 × 260 tile verified")

    for password in (None, "wrong"):
        try:
            pdf.PdfDocument(ROOT / "locked.pdf", password=password)
        except pdf.PdfiumError as exc:
            assert exc.err_code == raw.FPDF_ERR_PASSWORD
        else:
            raise AssertionError("Protected input unexpectedly opened")
    with pdf.PdfDocument(ROOT / "locked.pdf", password="marsh") as doc:
        assert len(doc) == 1 and "Reed beds" in doc[0].get_textpage().get_text_bounded()
        compare(doc[0].render().to_pil(), "locked-1.png")


def benchmark(path):
    start = perf_counter()
    with pdf.PdfDocument(path) as doc:
        assert len(doc) == 500
        times = []
        for index in (0, 1, 2, 3, 4, 99, 249, 399, 498, 499):
            before = perf_counter()
            page = doc[index]
            bitmap = page.render(scale=2)
            assert (bitmap.width, bitmap.height) == (1224, 1584)
            times.append((perf_counter() - before) * 1000)
            if index == 0:
                print(f"Open to first bitmap {(perf_counter() - start) * 1000:.2f} ms")
            bitmap.close()
            page.close()
        peak_kib = int(
            Path("/proc/self/status").read_text().split("VmHWM:")[1].split()[0]
        )
        print(
            f"Next pages median {median(times[1:]):.2f} ms, peak RSS {peak_kib / 1024:.1f} MiB"
        )


if __name__ == "__main__":
    import sys

    if len(sys.argv) > 1:
        benchmark(sys.argv[1])
    else:
        check()
