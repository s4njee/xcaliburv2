# xview — product and delivery plan

**Goal** — Open a photo, PDF, Word or Markdown document as easily as in macOS Preview. Launch xview
on its own or take a file from xxplorer into a full viewer without losing your place in the
file manager. The same window, rendering engine and shortcuts serve both routes.

**Next direction** — [backlog.md](backlog.md) lists the work to grow xview into a Finder for Linux,
as the owner decided on 2026-12-30. xview gets its own window and views on xxplorer's headless
crates. None of that is built, so this plan still describes the viewer.

**Status** — M0 through M4 and the stories after v1 (21–25) are complete. M5 is current: what
is left is the [release checklist](#release-checklist), which needs a clean Linux desktop.
The first release targets Linux on KDE Plasma and Wayland, following xxplorer. macOS Preview
is the interaction reference.

## 1. What the first release feels like

- **From the desktop** — Launch xview to an empty window with **Open…** and a drop target.
  Open a single file directly on the canvas. Open several together to browse them in order.
- **From xxplorer** — Press Space to glance at a file. Choose **Open in xview** to keep
  reading while browsing elsewhere. The viewer stays open if xxplorer quits. Double-click
  continues to respect the desktop's chosen default for each file type.
- **In the viewer** — A compact toolbar shows the filename, sidebar toggle, zoom, fit and
  relevant document controls. The canvas gets the remaining space. A collapsible sidebar
  switches between **Files** for a selection and **Pages** for the current document.
  With one image, both lists stay out of the way.
- **When something fails** — Keep the other files usable. Explain what happened for this
  item and offer an appropriate action such as **Retry** or **Open With…**. Never send a
  file back through the default opener in a loop.

### Release scope

| Input | Required for v1 | Boundary |
|---|---|---|
| JPEG, PNG, WebP, GIF, BMP, TIFF | Correct orientation, transparency, fit, actual pixels, pan, zoom, temporary rotation and image information | Show the first frame or image for animated or multi-image files and label that limitation. |
| PDF | All pages, continuous scroll, page thumbnails, jump to page, fit width, find, select and copy available text, password prompt | Image-only scans remain viewable. Explain when there is no searchable text. |
| Word `.doc` and `.docx` | Local, paginated, read-only preview with the same navigation and text tools as PDF | Layout can vary with fonts and conversion. Identify the original file and offer to open it in an editor. |

Viewing must leave the original untouched. Printing, saving edited copies, markup, page
organizing, animation, TIFF pages and extra photo formats came after this scope, in E8. Word editing, OCR, cloud conversion and direct remote URI
handling are outside v1. Files available through a mounted filesystem use the local path flow.

## 2. Architecture and integration

Use the [Rust workspace](../../Cargo.toml) and its pinned GPUI and mkit dependencies. Follow
[xxplorer's theme](../../xxplorer/crates/xx-ui/src/theme.rs), focus, scale and window conventions.
Use the full `xview` prefix for packages because [xv](../../tools/xv/README.md) is a separate product.

| Proposed package under `apps/xview/crates/` | Responsibility |
|---|---|
| `xview` | Standalone executable, command line, desktop activation and window lifetime. |
| `xview-ui` | GPUI window, canvas, sidebars, accessible controls, dialogs and shortcuts. |
| `xview-core` | Headless file classification, ordered sessions, page geometry, viewport, cache policy and worker requests. |
| `xview-worker` | Supervised image decoding, PDF rendering and text extraction, plus isolated Word conversion. Ship with xview. |

**Opening contract.** `xview` opens an empty window. `xview -- PATH…` opens one window per
invocation with files in argument order. Resolve relative paths against the caller's working
directory. Keep paths as OS strings through launch and loading. The desktop entry uses
`Exec=xview -- %F`. No running xxplorer instance, private service or xxplorer installation
is required. Neither app links the other's UI.

**Rendering contract.** Probe content in a worker. Return document identity, page sizes and
capabilities before requesting visible pixels, thumbnails or text. Tag replies with the file
revision and request generation. Drop stale work on a file switch, reload or zoom. Prioritize
visible tiles, prefetch adjacent pages within a byte budget and evict distant results. Keep
source data, decoded pixels and GPU textures within measured limits. A worker failure affects
one item. The user can cancel, retry or move on.

**Word path.** Evaluate [LibreOffice's headless PDF conversion and separate user profile](https://help.libreoffice.org/latest/en-US/text/shared/guide/start_parameters.html)
in M0. Convert a private copy locally, then pass the result to the PDF reader. Keep the
original path for the title, Reveal and Open With. Give the converter a disposable profile,
read-only input, private output and no network or access to personal files. Disable macros
and external updates. If isolation is unavailable, fail closed with an explanation. Clean up
on success after use, cancellation, failure and restart after a crash. Treat a missing
converter as a packaging issue for the full release.

### Reuse map

| Existing code | Planned use |
|---|---|
| [Openers](../../xxplorer/crates/xx-ui/src/openers.rs), [selection and menus](../../xxplorer/crates/xx-ui/src/shell/mod.rs), [desktop launch](../../xxplorer/crates/xx-desktop/src/launch.rs) | Discover xview by desktop ID and reuse multi-file launch and activation. The existing Open With menu uses the first item's type. Check the whole selection for the dedicated action. |
| [Preview and Quick Look](../../xxplorer/crates/xx-ui/src/shell/preview.rs), [folder Gallery](../../xxplorer/crates/xx-ui/src/shell/gallery_view.rs), [photo library](../../xxplorer/crates/xx-ui/src/shell/gallery.rs) | Add explicit handoff actions. Preserve Space, Esc, F11, selection, scrolling and existing preview behavior. |
| [xx-thumb](../../xxplorer/crates/xx-thumb/src/lib.rs), [worker limits](../../xxplorer/crates/xx-thumb/src/helper.rs), [xx-meta](../../xxplorer/crates/xx-meta/src/lib.rs) | Reuse compatible thumbnail and metadata work where useful. Render the canvas from the original. A thumbnail or a page count cannot establish full document support. |
| [xx-preview](../../xxplorer/crates/xx-preview/src/lib.rs), [printing](../../xxplorer/crates/xx-sys/src/print/) | Leave xxplorer's specialized previews in place. Evaluate the existing portal print flow for the follow-up release. |

## 3. Epics and user stories

Each row is a backlog item. Mark it complete when its acceptance checks pass. The milestone
table below gives the build order.

### E1 — Prove the rendering paths

| ID | Story | Done when |
|---|---|---|
| XVW-01 ✅ | As a reader, I can trust that the viewer shows the whole file. | Build a redistributable fixture set for every promised format. Record expected orientation, page counts, text samples and reference views, including a scan, tables, headers, embedded images and non-Latin text. |
| XVW-02 ✅ | As a reader, I can zoom into fine detail and select PDF text. | Trial image decoders and a PDF engine on the fixtures. Verify pixel detail, rotated page coordinates, text boxes, password handling and partial rendering. Record licensing, packaging, memory and latency results before choosing engines. |
| XVW-03 ✅ | As a Word user, I can read both old and new documents offline. | Render a real binary DOC and an OOXML DOCX in isolation. Compare pages against reference views with known fonts. Record layout differences, test missing fonts and prove that a running office session is untouched. |

**XVW-01 complete** — [Ten original inputs and seven reviewed views](fixtures/README.md).
The [independent fixture check](spikes/m0/check_fixtures.py) passed, including binary DOC
structure, DOCX content, EXIF, alpha, frame counts, PDF rotation and scan validation.

**XVW-02 complete** — [Rust image and PDFium trials](spikes/m0/RESULTS.md) passed.
Use the six tested codecs and a private PDFium worker. The results include pixel checks,
rotated hit testing, password behavior, licensing, memory and timing budgets.

**XVW-03 complete** — The [Word trial](spikes/m0/RESULTS.md#xvw-03--doc-and-docx) passed
for DOC and DOCX with the expected fonts and with substitutions. Use distro Writer in a
Bubblewrap sandbox.

### E2 — Standalone app and file sessions

| ID | Story | Done when |
|---|---|---|
| XVW-04 ✅ | As a desktop user, I can launch xview independently. | Add workspace packages, an executable and a themed window. With xxplorer absent, app launch, Ctrl+O, drag and drop and command-line paths all reach the same loader. Cancelling Open preserves the current view. |
| XVW-05 ✅ | As a reviewer, I can browse a mixed selection in one window. | The Files sidebar preserves order. Previous and Next File restore each item's page, zoom and scroll position. Removing an item only closes its view. A bad item does not prevent opening the rest. |
| XVW-06 ✅ | As a user, I can keep working while a file loads. | Show cancellable loading and per-item errors. Switching files rapidly never paints the previous file over the new one. Closing a window stops its jobs and releases resources. |

**XVW-04 complete** — Built and launched independently. On a private desktop, CLI,
a real file drag, and Ctrl+O with a test file chooser all opened images. Cancelling the
chooser preserved the current file.

**XVW-05 complete** — Verified ordered navigation through an image, unsupported PDF
and another image. Returning to the first image restored its exact canvas. Ctrl+W
removed the selected entry and left the source file in place.

**XVW-06 complete** — A paused decode cancelled from the window and its worker was
reaped. Killing a decoder showed a per-file error. Navigating away and back reopened
the 50 MP JPEG. Closing with a paused worker ended both processes.

### E3 — Photos and images

| ID | Story | Done when |
|---|---|---|
| XVW-07 ✅ | As a photographer, I see correctly oriented images and can inspect their details. | Every v1 image fixture opens. Apply EXIF orientation once, show alpha against a checkerboard and display dimensions, format and size. Label first-frame previews. |
| XVW-08 ✅ | As a designer, I can inspect individual pixels. | Fit, 100%, pointer-centered zoom, drag to pan, rotate by 90° and fullscreen work with mouse and keyboard. At 100% one image pixel maps to one device pixel on tested display scales. Reopening restores the original orientation. |

**XVW-07 complete** — The app worker passed pixel, alpha and EXIF checks for the six
image formats. The window displayed format, dimensions, size and the TIFF first-frame
label during the drag-and-drop trial.

**XVW-08 complete** — Verified Fit, pointer-centered wheel zoom, drag pan, rotation
and fullscreen with mouse and keyboard. At 100%, a 160 × 96 chart occupied exactly
160 × 96 device pixels at 100% and 125% display scaling.

### E4 — PDF reading

| ID | Story | Done when |
|---|---|---|
| XVW-09 ✅ | As a reader, I can move through a long document. | Page thumbnails, page number entry, Page Up/Down and continuous scrolling stay synchronized. Fit Width and zoom preserve the reading position across mixed page sizes and rotations. |
| XVW-10 ✅ | As a researcher, I can find and copy a passage. | Ctrl+F, next and previous matches, highlights, text selection and Ctrl+C work after zoom and rotation. Distinguish no matches from no text layer. |
| XVW-11 ✅ | As a reader, I can unlock a protected PDF privately. | A masked prompt supports retry and cancel. Never put passwords in arguments, logs, history or persistent storage. Closing the document drops its unlocked state. |

**XVW-09 complete** — The viewer scrolled mixed and rotated pages, showed synchronized
thumbnails and jumped to page 375 of a 500-page fixture from the page entry. Rendering
uses on-demand tiles and the layout tests cover reading position across scale changes.

**XVW-10 complete** — Found and advanced through matches in a 500-page PDF. Selected
the rotated “Compass” text and pasted the clipboard contents into Find. Verified
distinct messages for an unmatched query and an image-only scan.

**XVW-11 complete** — The masked input rejected a wrong password, rendered the
correctly unlocked page and cancelled without leaving a worker running. Passwords
travel through the private pipe. Closing the document closes that PDF session.

### E5 — Word reading

| ID | Story | Done when |
|---|---|---|
| XVW-12 ✅ | As a reader, I can open DOC and DOCX in the same viewer. | Show conversion progress, then all rendered pages through E4. Find and copy work where text is available. Mark the preview read-only. Opening in an editor passes the original Word file. |
| XVW-13 ✅ | As a reader, I know when a preview is incomplete or unavailable. | Explain possible layout differences. Missing converter, protected input, timeout, corrupt output and cancellation each have a tested recovery path. A changed source invalidates its preview. No private artifacts survive cleanup. |

**XVW-12 complete** — A binary DOC and OOXML DOCX each rendered both pages via
the PDF reader, including their headers, table, Cyrillic text and image. Verified
viewing and finding text in a mixed image, PDF and Word session. The editor chooser
received the original DOCX descriptor.

**XVW-13 complete** — A missing Writer or Bubblewrap, a protected DOCX, an
invalid source container and a broken converter output each produced an error.
Cancellation and the 30 s timeout reaped their workers. Replacing an open DOCX
reloaded its preview. Writer profiles and copies lived in private mounts, and
the converted PDF stayed in an anonymous file for the lifetime of the preview.

### E6 — xxplorer and desktop integration

| ID | Story | Done when |
|---|---|---|
| XVW-14 ✅ | As a Linux user, I can choose xview as my viewer. | Install an icon and desktop entry with the supported MIME types. Open With works from xxplorer and another file manager. Double-click uses xview only for types the user assigns to it. Installation leaves existing defaults alone. |
| XVW-15 ✅ | As an xxplorer user, I can open a selection in one viewer. | **Open in xview** passes all eligible selected files in visible order in one launch. Offer it only when xview is installed and every selected item is supported and locally addressable. Preserve ordinary Open With for other selections. |
| XVW-16 ✅ | As a Quick Look or Gallery user, I can keep the current item open. | Add the action to Quick Look, the inspector and both Gallery surfaces for supported items. Open the displayed item even if several files are selected. Keep xxplorer's location and selection intact. A launch failure leaves the preview usable. |
| XVW-17 ✅ | As a viewer user, I can locate the original. | **Show in Folder** asks the desktop file manager to reveal the source, including for Word previews. It works with xxplorer as the handler and falls back to opening the parent folder when selection is unavailable. |

**XVW-14 complete** — Installed the icon and desktop entry in a temporary XDG tree.
Open With launched xview from xxplorer and PCManFM. Gwenview remained the configured
PNG default, and the installer left the MIME preferences byte-for-byte intact.

**XVW-15 complete** — On a private Wayland desktop, the dedicated menu launched one
viewer with both image paths in display order and preserved the selection. Adding a
text file hid the dedicated action while leaving the ordinary menu available.

**XVW-16 complete** — Quick Look, the inspector, folder Gallery and the photo library
each handed off the displayed image on the private Wayland desktop. The handoff left
the preview and selection in place. Aggregate selection previews keep their existing
behavior.

**XVW-17 complete for M2** — Show in Folder selected the source in an xxplorer
instance owning FileManager1 on the private bus. With the file manager closed, it
passed the source's parent to the desktop opener. Word uses the same source path
contract and will be checked again in M4.

### E7 — Safety, responsiveness and release

| ID | Story | Done when |
|---|---|---|
| XVW-18 ✅ | As a user, I can inspect unfamiliar files safely. | Validate regular files and bounded content probes. Reject FIFOs, devices and excessive allocations. Limit worker time, memory and output. Test corrupt data, oversized images, blocked external references and forced worker exits. No document code runs. |
| XVW-19 ✅ | As a keyboard user, I can navigate without losing focus. | Label controls, show focus, support keyboard access to both sidebars and restore focus after dialogs. Esc dismisses the active prompt or fullscreen first. Verify light and dark themes, fractional scaling and a narrow window. |
| XVW-20 | As a user, I can install a complete viewer and keep it responsive. | Package the worker and declare runtime dependencies. Add project CI and installation notes. Pass the release checks below on a clean desktop with and without xxplorer. |

**XVW-18 complete for M1** — Only the six raster formats reach decoding. Tests
rejected a device, FIFO, oversized dimensions, truncated PNG and unsupported documents.
The supervised worker has memory, CPU, file-output and wall-clock limits. PDF and Office
parsing and their external-content checks belong to M3 and M4.

**XVW-19 complete** — On private Wayland, Tab reached both sidebars with visible
focus. Enter selected a page and switched files. Tested light and dark appearance,
125% scale and a 610-pixel-wide window. Page entry remained usable after dismissing
the chooser. Escape dismissed the password prompt and exited image fullscreen.

**XVW-20 release candidate verified** — The local installer, runtime discovery,
project CI and README are in place. Private xxplorer sessions showed the handoff
when installed and the ordinary context menu without it. The verification below
records the remaining release checks.

### E8 — After v1

| ID | Story | Done when |
|---|---|---|
| XVW-21 ✅ | As a reader, I can print the current file. | Print through the desktop dialog. Verify page ranges, scaling and cancellation for images, PDFs and rendered Word pages. |
| XVW-22 ✅ | As a reviewer, I can mark up and export a copy. | Highlight PDF text, draw, add notes, crop or rotate images, undo and redo, then reopen an exported copy. Confirm any replacement and preserve the source on failure. |
| XVW-23 ✅ | As a reader, I can organize PDF pages. | Reorder, rotate, remove and combine pages into a new PDF. Verify page order and orientation after reopening. |
| XVW-24 ✅ | As a photographer, I can browse more image formats. | Evaluate HEIC, AVIF, RAW, animation and multi-page TIFF separately. Advertise each capability only after its decoding, navigation and packaging tests pass. |
| XVW-25 ✅ | As a reader, I can read Markdown documents as formatted text. | Show headings, lists, tables, code, quotes, links and local pictures. Find and copy text, follow links between files and refresh when the source changes. Load nothing from the network and run nothing. |

**XVW-21 complete** — Ctrl+P uses the desktop print portal. A private test
portal received one Letter page at 50% from each of PNG, PDF and DOCX. It
received no print request after cancellation for any of the three inputs.
Reopening the selected PDF page confirmed its rotated text and the expected
2× size change between 50% and 100%. Preparing a print PDF requires PDFium.

**XVW-22 complete** — In the window, a highlight, a drawing and a note were added, undone and
redone, saved and seen again in the reopened copy. A photo was cropped, rotated, saved and
undone. Saving over the open file was refused, and a failed or late save leaves an existing
file as it was. Closing the file, opening another or closing the window asks before it drops
unsaved PDF changes. Placing a note now puts the cursor in its text field.

**XVW-23 complete** — Pages were moved with the keyboard and by dragging, rotated, removed
and combined with a second PDF in the window. The reopened copy had the new order and
orientation, which a worker test also checks with annotations. A copy cannot replace any
file that it takes pages from, and protected PDFs are not combined.

**XVW-24 complete** — Each capability was evaluated on its own:

- **HEIC and AVIF** use the system's libheif and **RAW** uses its LibRaw. Both are loaded only
  inside the decoding worker, so xview has no hard dependency on them. The installer
  registers their types only when the libraries are present. A RAW photo that LibRaw cannot
  develop shows the camera's own JPEG, labeled as such.
- **Animation** plays GIF, APNG and WebP from a worker with a bounded frame cache, with
  pause and frame steps. AVIF and HEIC sequences show their main photo.
- **Multi-page TIFF**, BigTIFF included, has page navigation. Rotation and crop stay per page.

XVW-22 to XVW-24 were checked on Linux arm64 (Debian 13) under X11 with software rendering. The RAW inputs
are synthetic, so photos from real cameras are still to be tried. A 49 MP HEIC took up to
400 MiB of worker memory and a 60 MP RAW about 1 GiB, under a limit of 1.5 GiB. HDR and
embedded color profiles are not handled.

**XVW-25 complete** — Asked for by the owner on 2026-12-30. The reader draws a flat list of
blocks, and only those near the view, so a 12 MB file with 13,199 headings opened, paged and
searched without a wait in a debug build. The parser and the rules for links are in
`xview-core` with their tests. Pictures use the image worker. A document cannot name files by
an absolute path, reach another top folder such as `/net`, load from the web or start a
program: files that xview does not show go to the desktop's application chooser. In the window, find,
selection, copy, keyboard and pointer links, a link to a heading in another file, refresh
after an edit, light and dark themes and a 610-pixel width were checked on Linux arm64
(Debian 13) under X11. The bundled fonts have no italics, so xview carries slanted cuts of
them. Left for later: printing, SVG pictures and formulas.

## 4. Delivery order and exit checks

| Milestone | Stories | Exit demonstration |
|---|---|---|
| M0 · Complete — feasibility | 01–03 | Choose renderers and a distributable Word conversion path. Record fixture results, isolation tests, reference hardware and numeric performance budgets. Resolve blockers before promising support. |
| M1 · Complete — standalone image viewer | 04–08, 18 | Open and browse a photo set without xxplorer. Cancel a slow decode and recover from a worker crash. |
| M2 · Complete — desktop and xxplorer | 14–17 | Open images from xxplorer, close the file manager and continue viewing. Enable further MIME types as their readers pass. |
| M3 · Complete — PDF reader | 09–11 | Read, search and copy from a long PDF launched through either route. Verify scans and password prompts. |
| M4 · Complete — Word reader | 12–13 | Open DOC and DOCX offline alongside an image and PDF. Verify fidelity, cancellation and cleanup. |
| **M5 · Current — v1 release** | 19–20 and regression checks for 01–18 | Install on a clean machine and pass the complete matrix below. |
| After v1 · Complete | 21–25 | Print, mark up, organize pages, and open animations, TIFF pages, HEIC, AVIF, RAW and Markdown. |

### M1 verification

Run the standalone build using the [xview instructions](README.md). Four Rust tests passed
across the viewer packages, along with formatting and Clippy. The application launched
and submitted frames to a private KWin Wayland compositor. Input checks used a separate
X11 desktop, including mock portal accept and cancel, GTK file drag, keyboard navigation,
fullscreen, and actual-pixel comparisons at 100% and 125% desktop scale. Native Wayland
input and the release first-paint targets remain for the release checks.

The executable reuses its own build for the image worker on Linux, so a package update
during a viewing session cannot mix worker and viewer protocol versions. The first
deliverable is an image viewer. PDF and Word rendering were exercised in M0's probes
and enter the app in M3 and M4.

### M2 verification

A private labwc Wayland session and temporary XDG directories covered the desktop install,
xxplorer and PCManFM Open With, all four xxplorer preview surfaces, the ordered selection
handoff, FileManager1 reveal and the parent-folder fallback. The viewer stayed running
when xxplorer quit. The test used a direct-launch substitute for systemd-run because the
private bus does not expose the live desktop's systemd user manager. See
[desktop install instructions](README.md#desktop-installation).

### M3 verification

The PDFium-backed reader passed the rotated and image-only fixtures and opened the
500-page test document through both CLI and xxplorer Quick Look on private Wayland.
The worker handles metadata, text and visible regions from a single document session.
The installer registers PDF support when a compatible PDFium runtime is present.

### M5 release candidate verification

The release build installed into a new XDG data directory, advertised all v1 media
with the tested PDFium and Writer runtimes present, and preserved the configured
PNG default. A private KWin Wayland session captured the installed viewer showing
the mixed desktop launch and the illustrated Word fixture. A native Wayland drop
transferred the mixed fixture set. The fixture hashes matched after viewing. A
native image worker rejected missing, unreadable and truncated files and opened
paths with spaces, leading dashes and raw non-UTF-8 bytes.

Targeted formatting, Clippy for xview and xxplorer, 262 ordinary tests and three
native document tests passed. The workspace-wide formatting command reported
existing differences. Workspace-wide Clippy and tests stopped at the existing
`ashpd` runtime feature conflict documented in the workspace manifest. The xview
CI entry runs separate checks for all four xview packages.

The image loader now displays the overview while the full image transfers. On
the M0 host under concurrent load, the reference 50 MP JPEG first paint was
0.71–2.29 s (median 0.77 s), with up to 343 MiB sampled worker RSS. The striped
50 MP input painted in 0.68–1.02 s. The illustrated 500-page PDF first paint was
0.51–1.10 s, with up to 14 MiB sampled worker RSS. Full-page PDF worker round trips
took 147–157 ms for the first bitmap and 9–17 ms median for subsequent pages.
The Word fixture first painted in 2.12–4.07 s. Some fresh processes exceeded the M0
first-paint targets. The filesystem cache was left in place. Repeated opens left no
workers running after exit, and a deliberately stopped image worker was cancelled
and reaped within 537 ms including synthetic input setup. The 100 ms on-screen
cancellation target needs a frame-timed check.

### Release checklist

- [ ] Run formatting, Clippy and tests for xview and touched xxplorer packages. Include headless
      tests for type detection, page transforms, cache eviction, cancellation and stale replies.
- [ ] Open each format from the launcher, command line, drop target, xxplorer Open With and
      Quick Look handoff. Check mixed selections, spaces, leading dashes and non-UTF-8 paths.
- [x] Test desktop registration on a private session bus with temporary XDG directories.
      Confirm no default changes, no duplicate windows per explicit handoff and normal
      xxplorer behavior when xview is absent.
- [ ] Measure cold first paint, page turns, peak memory and cancellation time against M0
      budgets with a 50 MP photo, a 500-page PDF and an illustrated Word file. Repeat
      open/close cycles and check for retained textures, orphan processes and temporary files.
- [ ] Compare fixture hashes before and after viewing. Exercise missing, replaced, malformed
      and permission-denied files. Review screenshots on Plasma Wayland and record any
      known Word layout differences in the release notes.
