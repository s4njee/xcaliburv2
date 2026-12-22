# xview

xview is a standalone image, PDF and Word viewer for Linux with xxplorer integration.
The [plan](plan.md) tracks releases and follow-up features. xview opens JPEG,
PNG, WebP, GIF, BMP and TIFF. Animated and multipage images show their first view.
PDF reading requires the PDFium runtime. DOC and DOCX previews also require
LibreOffice Writer and Bubblewrap.

Run these commands from the workspace root.

```sh
cargo run -p xview
cargo run -p xview -- -- apps/xview/fixtures/chart.jpg apps/xview/fixtures/chart.png
```

Open files with Ctrl+O or by dropping them onto the window. The file chooser uses the
desktop portal. Select entries from the Files sidebar or use Alt+Left and Alt+Right.
Set `XVIEW_THEME=light` or `XVIEW_THEME=dark` to override the desktop appearance.
Ctrl+W closes the current file. Press 0 to fit, 1 for actual pixels, and + or − to zoom.
The wheel zooms toward the pointer and dragging pans. Rotate with Ctrl+R and toggle
fullscreen with F11. Escape exits fullscreen or cancels a load.

Each load runs in a separate process started from the same executable. The worker decodes
the original under resource limits. The viewer holds the active image, shows a reduced
overview at low zoom, and uploads only visible tiles for detailed viewing. Rotation is
temporary. The worker's input limits are 128 MiB, 64 million pixels and 32,768 pixels
along either edge.

## PDF reading

Set `XVIEW_PDFIUM` to an absolute path to a compatible `libpdfium.so` for development.
The tested runtime is PDFium 159.0.8149.0 without V8 or XFA, as described in the
[rendering trial](spikes/m0/RESULTS.md). Use Ctrl+L to jump to a page and Ctrl+F to
find text. Ctrl+0 fits the page width. Ctrl+Equals and Ctrl+Minus zoom. Ctrl+G and
Ctrl+Shift+G move between matches. Drag to select text and press Ctrl+C to copy it.
Image-only scans can be viewed.

## Word previews

DOC and DOCX use a disposable Writer profile inside Bubblewrap and render the
converted pages in the PDF reader. Fonts and conversion can affect pagination
and placement. **Open in Editor…** opens the desktop application chooser for
the original. xview refreshes the preview when the source changes.

Install your distribution's Writer and Bubblewrap packages. For a development
Writer installation outside the distribution paths, set `XVIEW_OFFICE` to the
absolute directory containing `program/soffice`.

## Printing

Use **Print…** or Ctrl+P to open the desktop print dialog. xview formats the
selected pages for the chosen paper size, margins and scale. Preparing a print
document requires PDFium, including for images. Unlocked protected PDFs can be
read in xview. Printing is available for unprotected documents.

## Desktop installation

```sh
apps/xview/scripts/install-local.sh
```

The installer packages the worker in the executable and registers the desktop entry and
icon for your account. Use `--bin target/debug/xview` with an existing development build.
`XVIEW_PREFIX` controls the executable directory and defaults to `~/.local`.
Restart a running xxplorer session to refresh its desktop app index. Choose xview in
**Open With**, or use **Open in xview** for a supported selection or the current preview.
Use **Show in Folder** to reveal the original in your file manager.
The installer preserves the existing default applications. Pass `--pdfium
/path/to/libpdfium.so` to install the PDF runtime beside xview and register PDF support.

Run the package checks from the workspace root.

```sh
cargo fmt -p xview -p xview-core -p xview-ui -p xview-worker --check
cargo clippy -p xview -p xview-core -p xview-ui -p xview-worker --all-targets -- -D warnings
cargo test -p xview -p xview-core -p xview-ui -p xview-worker
```
