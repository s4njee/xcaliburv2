# xview

xview is a standalone image, PDF, Word and Markdown viewer for Linux with xxplorer integration.
The [plan](plan.md) tracks releases and follow-up features. xview opens JPEG,
PNG, WebP, GIF, BMP and TIFF. Animated GIF, PNG and WebP images play, and every page of a
TIFF can be viewed. HEIC, AVIF and camera RAW photos open when libheif and LibRaw are installed.
PDF reading requires the PDFium runtime. DOC and DOCX previews also require
LibreOffice Writer and Bubblewrap. Markdown needs nothing else.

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

Crop with Ctrl+Shift+C and Enter. Ctrl+Z and Ctrl+Shift+Z undo and redo. **Save Copy…** or
Ctrl+Shift+S writes the cropped and rotated image to a new file and leaves the original alone.

## Animations and multipage images

Animations play as many times as the file asks for. Space plays and pauses. The comma and
period keys, or Page Up and Page Down, show the previous and next frame or TIFF page. Each
TIFF page keeps its own rotation and crop. A saved or printed copy holds the view on screen.

## HEIC, AVIF and camera RAW

xview loads libheif and LibRaw from the system when a photo needs them. On Debian and Ubuntu
the packages are `libheif1`, `libheif-plugin-libde265` (HEIC), `libheif-plugin-dav1d` (AVIF)
and `libraw23t64`. Without them these photos show an error that says what is missing.

RAW photos are developed with the camera's white balance. When LibRaw does not know the
camera, xview shows the JPEG that the camera stored and labels it **Camera's preview**.
Only the main photo of a HEIC or AVIF file is shown. HDR photos are shown in standard range.

## PDF reading

Set `XVIEW_PDFIUM` to an absolute path to a compatible `libpdfium.so` for development.
The tested runtime is PDFium 159.0.8149.0 without V8 or XFA, as described in the
[rendering trial](spikes/m0/RESULTS.md). Use Ctrl+L to jump to a page and Ctrl+F to
find text. Ctrl+0 fits the page width. Ctrl+Equals and Ctrl+Minus zoom. Ctrl+G and
Ctrl+Shift+G move between matches. Drag to select text and press Ctrl+C to copy it.
Image-only scans can be viewed.

### Mark up a copy

**Markup** or Ctrl+Shift+M shows the highlight, drawing and note tools. **Save Copy…** or
Ctrl+Shift+S writes a new PDF. xview never writes to the open file and asks before it
discards changes that were not saved.

### Organize pages

**Organize** or Ctrl+Shift+O shows every page in a grid. Changes go into a new PDF through
**Save Copy…**.

| Action | Mouse | Keyboard |
|---|---|---|
| Select | Click, Shift+click, Ctrl+click | Arrow keys, Shift+arrows, Ctrl+A |
| Move | Drag, or Move Back and Move Forward | Ctrl+Left, Ctrl+Right |
| Rotate | Rotate | Ctrl+R |
| Remove | Remove | Delete |
| Add the pages of another PDF | Add PDF… | |
| Undo and redo | Undo, Redo | Ctrl+Z, Ctrl+Shift+Z |
| Return to reading | Done | Escape |

## Word previews

DOC and DOCX use a disposable Writer profile inside Bubblewrap and render the
converted pages in the PDF reader. Fonts and conversion can affect pagination
and placement. **Open in Editor…** opens the desktop application chooser for
the original. xview refreshes the preview when the source changes.

Install your distribution's Writer and Bubblewrap packages. For a development
Writer installation outside the distribution paths, set `XVIEW_OFFICE` to the
absolute directory containing `program/soffice`.

## Markdown

Files that end in `.md`, `.markdown`, `.mdown`, `.mkd` or `.mkdn` open as formatted documents.
xview reads GitHub's Markdown: tables, task lists, footnotes, alerts, strikethrough and plain
web addresses, with colors in code blocks. It also reads the HTML that README files use for
pictures, line breaks and centering. Other HTML shows as its text, and scripts never run.
A file can be up to 16 MiB.

The document follows the file: when you save it in an editor, xview shows the new text and
keeps your place.

| Action | Keyboard |
|---|---|
| Find text, next and previous match | Ctrl+F, Ctrl+G, Ctrl+Shift+G |
| Zoom in, out and reset | Ctrl+Equals, Ctrl+Minus, Ctrl+0 |
| Scroll by a page | Page Up and Page Down, or Shift+Space and Space |
| Go to the start or the end | Home, End |
| Select everything, copy | Ctrl+A, Ctrl+C |
| Go to the next or previous link, open it | Tab, Shift+Tab, Enter |

Drag to select text, double-click for a word, and triple-click for a paragraph. **Contents**
shows or hides the list of headings.

Links to headings scroll to them. A link to another file that xview can show opens in the same
window, and Alt+Left goes back. Web links open in your browser, and any other file opens the
desktop's application chooser. Pictures are shown when they are files near the document.
xview does not load pictures from the web. It shows their description, and a click opens the
address in your browser. SVG pictures and printing are not supported for Markdown yet.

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
HEIC, AVIF and RAW are registered when their libraries are present, so run the installer
again after installing them.

Run the package checks from the workspace root.

```sh
cargo fmt -p xview -p xview-core -p xview-ui -p xview-worker --check
cargo clippy -p xview -p xview-core -p xview-ui -p xview-worker --all-targets -- -D warnings
cargo test -p xview -p xview-core -p xview-ui -p xview-worker
```

The tests that need libheif, LibRaw, PDFium or Writer are ignored by default. With the photo
libraries installed, run `cargo test -p xview --test image_worker -- --ignored`.
