#!/usr/bin/env python3
"""Cut the Dark theme's fonts from OpenCode's own (2026-12-14).

    make-opencode-fonts.py <opencode checkout>/packages/desktop/apps/desktop/assets/fonts

OpenCode sets its interface in Inter's variable font at weights 440, 530 and 600 with -0.04 px of
tracking at 13 px. GPUI has neither in-between weights nor tracking, so both go into static files:
a "Regular" that is 440, a "Medium" that is 530. They carry a family name of their own, as an
Inter installed on the machine would otherwise be picked instead. OpenMono is only subset.
Needs fonttools.
"""

import sys
from pathlib import Path

from fontTools import subset
from fontTools.ttLib import TTFont
from fontTools.varLib import instancer

OUT = Path(__file__).parent / "fonts"
TRACKING = -0.04 / 13
FEATURES = ["kern", "mark", "mkmk", "ccmp", "locl", "calt", "tnum", "case", "frac"]


def name(font, family, style, weight):
    table = font["name"]
    full = f"{family} {style}"
    for record in list(table.names):
        if record.nameID in (1, 2, 3, 4, 6, 16, 17, 21, 22, 25):
            table.removeNames(nameID=record.nameID)
    legacy = family if style == "Regular" else full
    for ident, text in [
        (1, legacy),
        (2, "Regular"),
        (3, full),
        (4, full),
        (6, full.replace(" ", "") if style == "Regular" else f"{family.replace(' ', '')}-{style}"),
        (16, family),
        (17, style),
    ]:
        table.setName(text, ident, 3, 1, 0x409)
    font["OS/2"].usWeightClass = weight


def trim(font):
    options = subset.Options()
    options.layout_features = FEATURES
    options.name_IDs = ["*"]
    options.notdef_outline = True
    options.hinting = False
    cutter = subset.Subsetter(options)
    cutter.populate(unicodes=font.getBestCmap().keys())
    cutter.subset(font)


source = Path(sys.argv[1])
for style, axis, weight in [("Regular", 440, 400), ("Medium", 530, 500), ("SemiBold", 600, 600)]:
    font = TTFont(source / "InterVariable.ttf")
    font = instancer.instantiateVariableFont(font, {"wght": axis, "opsz": 14})
    trim(font)
    step = round(font["head"].unitsPerEm * TRACKING)
    metrics = font["hmtx"].metrics
    for glyph, (advance, bearing) in metrics.items():
        if advance:
            metrics[glyph] = (max(advance + step, 0), bearing)
    if "STAT" in font:
        del font["STAT"]
    name(font, "Xcalibur Inter", style, weight)
    font.save(OUT / f"XcaliburInter-{style}.ttf")

font = TTFont(source / "OpenMono-Regular.ttf")
trim(font)
name(font, "Xcalibur OpenMono", "Regular", 400)
font.save(OUT / "XcaliburOpenMono-Regular.ttf")
