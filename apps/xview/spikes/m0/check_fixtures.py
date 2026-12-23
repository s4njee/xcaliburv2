"""Validate source structure independently of the candidate rendering engines."""

from pathlib import Path
from xml.etree import ElementTree
from zipfile import ZipFile

import olefile
from PIL import Image, ImageOps
from pypdf import PdfReader

ROOT = Path(__file__).resolve().parents[2] / "fixtures"


def check():
    for ext in ("jpg", "bmp", "png", "webp", "gif", "tiff"):
        with Image.open(ROOT / f"chart.{ext}") as im:
            assert ImageOps.exif_transpose(im).size == (160, 96)
            if ext == "jpg":
                assert im.getexif()[274] == 6 and im.size == (96, 160)
            if ext in ("gif", "tiff"):
                assert im.n_frames == 2
                im.seek(1)
                assert im.convert("RGB").getpixel((80, 48)) == (85, 34, 136)
            if ext in ("png", "webp"):
                assert [im.getpixel((x, 10))[3] for x in (10, 11)] == [64, 0]
    pages = PdfReader(ROOT / "field.pdf").pages
    assert [page.rotation for page in pages] == [0, 90, 0]
    assert (
        "North marsh" in pages[0].extract_text()
        and "Compass" in pages[1].extract_text()
    )
    assert not pages[2].extract_text().strip() and len(pages[2].images) == 1
    locked = PdfReader(ROOT / "locked.pdf")
    assert locked.is_encrypted and locked.decrypt("marsh")
    assert len(locked.pages) == 1 and "Reed beds" in locked.pages[0].extract_text()
    with olefile.OleFileIO(str(ROOT / "survey.doc")) as ole:
        assert ole.openstream("WordDocument").read(2) == b"\xec\xa5"
        assert ole.exists("1Table") or ole.exists("0Table")
    with ZipFile(ROOT / "survey.docx") as doc:
        tree = ElementTree.fromstring(doc.read("word/document.xml"))
        assert (
            len(tree.findall(".//{*}tr")) == 3
            and tree.find(".//{*}drawing") is not None
        )
        assert "Карта" in "".join(tree.itertext()) and b"MARSH SURVEY" in doc.read(
            "word/header1.xml"
        )
    for name, sizes in {
        "chart": [(160, 96)],
        "field": [(360, 240), (240, 360), (320, 192)],
        "locked": [(240, 120)],
        "survey": [(432, 360)] * 2,
    }.items():
        for n, size in enumerate(sizes, 1):
            stem = name if name == "chart" else f"{name}-{n}"
            with Image.open(ROOT / f"reference/{stem}.png") as view:
                assert view.size == size
                view.verify()
    print("10 inputs and 7 reference views verified")


if __name__ == "__main__":
    check()
