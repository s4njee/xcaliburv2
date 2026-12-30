#!/usr/bin/env python3
"""Slant the suite's fonts for the italics in Markdown documents (2026-12-30).

    make-slanted-fonts.py <the repository>/crates/gui/blackbird/assets/fonts

The bundled fonts have no italics, and GPUI does not slant a font by itself. The families get
names of their own, as the OFL asks of a changed font with a reserved name. Needs fonttools.
"""

import math
import sys
from pathlib import Path

from fontTools import subset
from fontTools.pens.filterPen import DecomposingFilterPen
from fontTools.pens.transformPen import TransformPen
from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.ttLib import TTFont

OUT = Path(__file__).parent / "fonts"
ANGLE = 10
FAMILIES = {"Geist": "Slant A", "XcaliburInter": "Slant B", "IBMPlexSans": "Slant C"}
# Latin, Greek and Cyrillic with their punctuation. Other scripts have no italics.
CHARACTERS = [*range(0x20, 0x530), *range(0x1E00, 0x2070), *range(0x20A0, 0x2200)]

source = Path(sys.argv[1])
slant = (1, 0, math.tan(math.radians(ANGLE)), 1, 0, 0)
for file, name in FAMILIES.items():
    for style, weight in [("Regular", 400), ("SemiBold", 600)]:
        font = TTFont(source / f"{file}-{style}.ttf")
        options = subset.Options()
        options.layout_features = ["kern", "ccmp", "locl"]
        options.hinting = False
        options.notdef_outline = True
        cutter = subset.Subsetter(options)
        cutter.populate(unicodes=CHARACTERS)
        cutter.subset(font)
        glyphs = font.getGlyphSet()
        slanted = {}
        for glyph in font.getGlyphOrder():
            pen = TTGlyphPen(None)
            # Without components, whose offsets would need their own slant.
            glyphs[glyph].draw(DecomposingFilterPen(TransformPen(pen, slant), glyphs))
            slanted[glyph] = pen.glyph()
        for glyph, outline in slanted.items():
            font["glyf"][glyph] = outline
            outline.recalcBounds(font["glyf"])
            advance, _ = font["hmtx"][glyph]
            font["hmtx"][glyph] = (advance, getattr(outline, "xMin", 0) or 0)
        family = f"Xcalibur {name}"
        table = font["name"]
        for ident in (1, 2, 3, 4, 6, 16, 17, 21, 22, 25):
            table.removeNames(nameID=ident)
        full = f"{family} {style} Italic"
        for ident, text in [
            (1, f"{family} {style}"),
            (2, "Italic"),
            (3, full),
            (4, full),
            (6, full.replace(" ", "")),
            (16, family),
            (17, f"{style} Italic"),
        ]:
            table.setName(text, ident, 3, 1, 0x409)
        os2 = font["OS/2"]
        os2.usWeightClass = weight
        os2.fsSelection = (os2.fsSelection & ~0x61) | 1
        font["head"].macStyle = 2
        font["post"].italicAngle = -ANGLE
        font.save(OUT / f"Xcalibur{name.replace(' ', '')}-{style}.ttf")
