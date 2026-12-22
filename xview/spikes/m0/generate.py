"""Regenerate synthetic inputs and independent Poppler reference views in a new directory."""

import argparse
import subprocess
from pathlib import Path
from tempfile import TemporaryDirectory

from docx import Document
from docx.shared import Inches, Pt, RGBColor
from PIL import Image, ImageDraw
from reportlab.lib.pdfencrypt import StandardEncryption
from reportlab.pdfgen import canvas


def images(root):
    # Asymmetric quadrants and a single-pixel grating reveal mirrored or scaled decodes.
    chart = Image.new("RGB", (160, 96))
    draw = ImageDraw.Draw(chart)
    for x, y, color in [
        (0, 0, "#da352d"),
        (80, 0, "#249c63"),
        (0, 48, "#2261c4"),
        (80, 48, "#f1bf36"),
    ]:
        draw.rectangle((x, y, x + 79, y + 47), fill=color)
    for x in range(48, 112):
        draw.line((x, 40, x, 55), fill="white" if x % 2 else "black")
    chart.save(root / "reference/chart.png")
    exif = Image.Exif()
    exif[274] = 6
    chart.transpose(Image.Transpose.ROTATE_90).save(
        root / "chart.jpg", quality=98, subsampling=0, exif=exif
    )
    chart.save(root / "chart.bmp")
    other = Image.new("RGB", chart.size, "#552288")
    for ext in ("gif", "tiff"):
        chart.save(
            root / f"chart.{ext}", save_all=True, append_images=[other], duration=200
        )
    alpha = chart.convert("RGBA")
    alpha.putpixel((10, 10), (218, 53, 45, 64))
    alpha.putpixel((11, 10), (0, 0, 0, 0))
    alpha.save(root / "chart.png")
    alpha.save(root / "chart.webp", lossless=True)


def documents(root):
    paper = canvas.Canvas(str(root / "field.pdf"), pagesize=(360, 240), invariant=True)
    paper.setTitle("Field observations")
    paper.setFont("Helvetica-Bold", 24)
    paper.drawString(24, 182, "North marsh")
    paper.setFont("Helvetica", 14)
    paper.drawString(24, 150, "Station 17 recorded 42 birds.")
    paper.drawImage(str(root / "chart.bmp"), 24, 24, 160, 96)
    paper.showPage()
    paper.setPageRotation(90)
    paper.setPageSize((240, 360))
    paper.setFont("Helvetica-Bold", 24)
    paper.drawString(32, 160, "Compass")
    paper.showPage()
    paper.setPageRotation(0)
    paper.setPageSize((320, 192))
    paper.drawImage(str(root / "chart.bmp"), 0, 0, 320, 192)
    paper.save()

    locked = canvas.Canvas(
        str(root / "locked.pdf"),
        pagesize=(240, 120),
        invariant=True,
        encrypt=StandardEncryption(
            "marsh", ownerPassword="fixture-owner", strength=128
        ),
    )
    locked.setFont("Helvetica-Bold", 18)
    locked.drawString(24, 60, "Reed beds")
    locked.save()

    doc = Document()
    section = doc.sections[0]
    section.page_width, section.page_height = Inches(6), Inches(5)
    section.left_margin = section.right_margin = Inches(0.5)
    section.top_margin = section.bottom_margin = Inches(0.7)
    section.header_distance = Inches(0.22)
    for style in ["Normal", "Header", "Heading 1"]:
        doc.styles[style].font.name = "Liberation Sans"
    doc.styles["Normal"].font.size = Pt(12)
    doc.styles["Heading 1"].paragraph_format.space_before = Pt(0)
    doc.styles["Heading 1"].font.color.rgb = RGBColor.from_string("165D65")
    section.header.paragraphs[0].add_run(
        "MARSH SURVEY     /     FIELD NOTES"
    ).bold = True
    doc.add_heading("Station 17", 1)
    doc.add_paragraph("Morning counts along the north bank.")
    table = doc.add_table(rows=3, cols=2)
    table.style = "Table Grid"
    for i, row in enumerate([("Species", "Count"), ("Heron", "12"), ("Egret", "30")]):
        for j, value in enumerate(row):
            table.cell(i, j).paragraphs[0].add_run(value).bold = i == 0
    doc.add_page_break()
    doc.add_heading("Карта", 1)
    doc.add_paragraph("The striped band marks the survey boundary.")
    doc.add_picture(str(root / "chart.bmp"), width=Inches(2.5))
    doc.core_properties.author = "xview"
    doc.core_properties.last_modified_by = "xview"
    doc.save(root / "survey.docx")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("destination", type=Path)
    parser.add_argument("--office", default="soffice")
    args = parser.parse_args()
    root = args.destination.resolve()
    root.mkdir()
    (root / "reference").mkdir()
    images(root)
    documents(root)
    # Only these freshly authored inputs are used outside the sandbox.
    with TemporaryDirectory() as tmp:
        office = [
            args.office,
            "-env:UserInstallation=" + Path(tmp).as_uri(),
            "--headless",
            "--convert-to",
        ]
        for fmt, dest in [("doc:MS Word 97", root), ("pdf", tmp)]:
            subprocess.run(
                [*office, fmt, "--outdir", dest, root / "survey.docx"],
                check=True,
                timeout=30,
            )
        for src in [root / "field.pdf", Path(tmp) / "survey.pdf"]:
            subprocess.run(
                ["pdftoppm", "-r", "72", "-png", src, root / "reference" / src.stem],
                check=True,
            )
        # Feed the public test password to the reader in memory.
        from pypdf import PdfReader, PdfWriter

        unlocked = PdfWriter(
            clone_from=PdfReader(root / "locked.pdf", password="marsh")
        )
        unlocked.write(str(Path(tmp) / "open.pdf"))
        subprocess.run(
            [
                "pdftoppm",
                "-r",
                "72",
                "-png",
                Path(tmp) / "open.pdf",
                root / "reference/locked",
            ],
            check=True,
        )
    if not (root / "survey.doc").is_file():
        raise RuntimeError("Writer did not export a binary Word document")


if __name__ == "__main__":
    main()
