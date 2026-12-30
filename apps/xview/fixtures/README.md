# xview test corpus

All text and charts are synthetic, created for this repository under its MIT OR Apache-2.0
license. No source photographs, user files or font binaries are included. See
[the generator](../spikes/m0/generate.py) and [trial instructions](../spikes/m0/README.md).
[photos.py](photos.py) makes the HEIC, AVIF, DNG, animation and TIFF page files.
Treat the committed references as reviewed inputs. Regenerate separately and review changes
before replacing them. Office timestamps and container metadata can change between exports.

| Input | Expected view |
|---|---|
| chart.jpg | Raw 96 × 160, EXIF 6. Rotate clockwise once to match [the upright chart](reference/chart.png). |
| chart.bmp | 160 × 96 RGB, identical to the chart. |
| chart.png, chart.webp | 160 × 96 lossless. Alpha at (10,10) is 64 and at (11,10) is 0. Elsewhere identical to the chart. |
| chart.gif, chart.tiff | Two frames or images. The first matches the chart and the second is solid purple. |
| chart.heic, chart.avif | The chart stored on its side with a rotation of its own. Opens upright at 160 × 96. Lossy. |
| chart.dng | A synthetic RAW photo of the chart. LibRaw develops it to 320 × 192. |
| unknown.dng | A RAW file with a compression that LibRaw cannot read. Only its stored JPEG preview can be shown. |
| frames.gif, frames.png, frames.webp | Three frames, red, green and blue, with a white corner. The GIF repeats once. |
| still.gif | One frame, which is not an animation. |
| pages.tiff, pages-big.tiff | Three pages: the chart, a green 90 × 60 page stored on its side, and a gray 50 × 40 page. The second file is a BigTIFF. |
| field.pdf | Three pages. [1](reference/field-1.png) is 360 × 240 pt with “North marsh” and 42 birds. [2](reference/field-2.png) is rotated 90° with “Compass” reading downward at x ≈ 168 in a 240 × 360 pt view. [3](reference/field-3.png) is a 320 × 192 pt simulated scan with no text layer. |
| locked.pdf | Public test password `marsh`. One [240 × 120 pt page](reference/locked-1.png) reading “Reed beds”. |
| guide.md, markdown/second page.md | One of each thing that the Markdown reader draws, and a page to follow a link to. The missing picture, the web picture and the unsafe links at the end are meant to stay closed. |
| survey.docx, survey.doc | Two 432 × 360 pt pages with a repeated MARSH SURVEY header. [1](reference/survey-1.png) has Station 17 and a 3 × 2 table with Heron 12 and Egret 30. [2](reference/survey-2.png) has Карта and the chart. |

The grating alternates black and white at each pixel from x=48 through 111, y=40 through
55. Quadrants clockwise from top left are red, green, yellow and blue. Allow JPEG rounding.
PDF references use Poppler at 72 dpi. Both Word inputs use the same baseline exported
directly from the authored DOCX by Writer 26.2.7.3 with Liberation Sans and Carlito available, then
rasterized by Poppler. The DOC is a Word 97 binary export. These are regression baselines,
not measurements of Microsoft Word's layout.
