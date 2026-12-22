# M0 rendering trials

[Reproduce the probes](README.md) with the [reviewed inputs](../../fixtures/README.md).
These experiments choose the engines. They do not install runtime libraries or implement the GUI.

## XVW-02 · Images and PDF

**Image choice.** Use Rust `image` 0.25.10, the workspace version, with only BMP, GIF, JPEG,
PNG, TIFF and WebP enabled. Its manifest declares MIT OR Apache-2.0. Compile these codecs
into the worker and include transitive notices in the release review. No system image
thumbnailer is needed. The release probe reads orientation before consuming the decoder and
applies it once. All six 160 × 96 views passed every pixel including the 1 px grating and
alpha. Maximum absolute channel error was 1/255 on EXIF-6 JPEG, zero on the others.
The two-frame GIF and TIFF decoded the expected first view. M1 still needs frame indicators
and preflight memory limits.

**PDF choice.** Use PDFium's C API in the dedicated worker, serializing operations within
a process. The trial calls this API through pypdfium2 5.15.2 with PDFium 159.0.8149.0
(Linux x86-64, 7.9 MiB shared library, no optional build flags). Keep Python test-only.
Pin a build without V8 or XFA for release. Ship a private library alongside the worker,
record its provenance and digest, retain [PDFium's BSD notice and third-party terms](https://pdfium.googlesource.com/pdfium/+/refs/heads/main/LICENSE)
and audit the exact build's dependency notices. Track upstream security fixes. Poppler
provides the independent test rasterizer.

- All three field pages and the unlocked page matched reference dimensions. Largest per-channel
  mean absolute differences against Poppler were 2.806, 0.588, 0.869 and 0.624 out of 255.
  The textless page contained zero characters.
- At 2×, search returned characters 0–6 of “Compass”. The first glyph's box mapped to
  approximately (320,66)–(355,97) on the 90° page. Page-to-device round trips stayed
  within half a point. A hit at its center returned character 0. The 80 × 260 bitmap
  rendered directly for that region matched the full render's crop exactly.
- Missing and incorrect passwords returned the password-specific error. The correct test
  password unlocked the expected text and image through the in-memory API.

### Measurements and proposed release budgets

CachyOS Linux x86-64, Ryzen 9 7950X (16 cores), 61.9 GiB RAM, Rust 1.100.1 release build,
CPython 3.12.16. Three fresh processes per engine, filesystem caches left warm. Times
begin at file open and end at decoded pixels. Peak resident memory is Linux VmHWM for
each process. No GPU upload, application startup or UI painting is included.

| Synthetic workload | Observed | Target on this host |
|---|---|---|
| 10,000 × 5,000 JPEG chart to RGBA | 326–374 ms, peak 334–337 MiB | ≤ 500 ms decode, ≤ 512 MiB worker RSS, ≤ 1 s first paint |
| 500-page illustrated PDF, 1,224 × 1,584 bitmap | 140–248 ms first page, 3.65–5.36 ms median for nine later pages per run, ≤ 46 MiB peak | ≤ 400 ms first bitmap, ≤ 750 ms first paint, ≤ 50 ms median page turn, ≤ 192 MiB worker RSS |

These are repeatable baselines for simple files. Recheck with photographs, complex scans
and cold startup at release. Limit the initial UI texture cache to 128 MiB and make
cancellation visible within 100 ms, with a 1 s deadline to reap an unresponsive worker.
Those UI targets remain unmeasured. The JPEG's RGB and RGBA buffers can coexist, so M1 must
bound the full working set before allocating and avoid simultaneous large decodes.

## XVW-03 · DOC and DOCX

Use distro-provided LibreOffice Writer and Bubblewrap on Linux. With no Writer installed
on the host, this trial used the official 26.2.7.3 build extracted to a temporary directory.
The archive matched The Document Foundation's published SHA-256. LibreOffice is available
under MPL 2.0 with additional terms for bundled components. Rely on the package manager
for Writer updates and its notices. The tested configuration requires unprivileged user
namespaces. Detect this at runtime and show a conversion error when isolation fails.

The test created a fresh Writer profile per conversion. It disabled macros, OLE and DDE
and set Writer's link update policy to Never. The test checked that the source and control
profile were inaccessible, the input copy was read-only, the session bus was absent and
the converter had an isolated network namespace with no routes. A separate headless Writer
session stayed running with identical profile contents once first-run writes had settled.
Original file digests matched afterward. Each job directory was removed after inspection.

| Fonts | DOC, pages 1 and 2 | DOCX, pages 1 and 2 |
|---|---|---|
| Liberation Sans and Carlito | 0.000 and 3.583/255 | 0.000 and 0.000/255 |
| DejaVu Sans fallback | 6.591 and 6.702/255 | 6.591 and 3.240/255 |

Values are the largest mean absolute channel differences against 72 dpi reference images.
Both formats retained the repeated header, table, Cyrillic heading, chart and two-page
layout. In DOC the chart's left edge moved 9 pt left during the Word 97 round trip.
Font fallback widened headings and shifted the surrounding text and chart. The references
come from Writer, so Microsoft Word fidelity remains unmeasured.

All four fresh sandbox conversions took about 1.1–1.6 seconds. Aim for first paint within
3 s for this fixture and use a 30 s conversion deadline initially. M4 still needs the
production supervisor, resource limits, stale-job cleanup and a larger layout corpus.
