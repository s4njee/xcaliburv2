"""Generate large disposable inputs. Benchmark each engine in a fresh child process."""

import subprocess
import sys
from pathlib import Path
from tempfile import TemporaryDirectory

from PIL import Image
from reportlab.pdfgen import canvas

from check_fixtures import ROOT


def run():
    with TemporaryDirectory() as tmp:
        jpg = Path(tmp) / "50mp.jpg"
        pdf = Path(tmp) / "500.pdf"
        Image.open(ROOT / "reference/chart.png").resize((10000, 5000)).save(
            jpg, quality=90
        )
        book = canvas.Canvas(str(pdf), pagesize=(612, 792))
        for n in range(500):
            book.drawString(40, 700, f"Field notes, page {n + 1}")
            book.drawImage(str(ROOT / "chart.bmp"), 40, 300, 480, 288)
            book.showPage()
        book.save()
        for _ in range(3):
            subprocess.run(["target/release/xview-image-probe", jpg], check=True)
            subprocess.run([sys.executable, "pdf.py", pdf], check=True)


if __name__ == "__main__":
    run()
