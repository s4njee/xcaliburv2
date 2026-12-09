# M1 browse verification

Hosted CI is deferred at the owner's direction. The local M1 engine is the
detached xc commit `2f71a40`. The UI uses its index, tree, rich entry metadata
and archive info directly. Neither the local xc checkout nor the public
repository was changed.

## Verified locally

- Locked debug and release builds, formatting, strict Clippy, and 33 regular
  workspace tests passed. The separate release benchmark also passed.
- The engine-tree integration tests use generated archives to verify implicit
  directories, normalized names, duplicate versions, unsafe-path labels and
  raw non-UTF-8 names. They also verify natural ordering, metadata sorts,
  whole-archive search and paths in error messages.
- GPUI coverage checks file-chooser selection and cancellation, unique
  archive tabs, keyboard tab switching, navigation, sorting, range selection,
  reordering, closing and keyboard tree navigation. A 1360 × 900 GPUI layout
  test measures the title, menu, tabs, toolbar, list header, status bar and
  both sidebar widths against the requested metrics within 2 logical px.
- A ten-tab GPUI test verifies that the initially active tab scrolls into
  view on first layout, Ctrl+Page Down wraps back to a visible first tab,
  and pointer drag and middle-click reorder and close tabs.
- Breadcrumbs measure the width of their actual location field. GPUI tests
  cover fitting all segments, collapsing at narrow widths, and using the
  keyboard to navigate into a hidden ancestor.
- The keyboard menu tests cover Alt mnemonics, arrow navigation, skipping
  disabled rows, submenu navigation, shared command dispatch, and focus
  restoration. F1 opens the shortcut guide. Esc clears focused archive search
  and returns to the list. The dense top menu uses a GPUI wrapper because the
  pinned mkit MenuBar uses a stacked mnemonic header and adds its popup to
  the layout flow. The column chooser uses mkit DropdownMenu, and the menus
  and toolbar use mkit KeyHint for shortcut labels.
- Right-clicking a column opens the column chooser at the pointer. GPUI
  tests hide and restore Size from the keyboard, keep Name visible, and
  dismiss the popup. A pointer test also grows Size by dragging its edge.
  Native KWin verified opening the menu and saving a changed column
  visibility setting, and a real drag resized Size from 84 px to 124 px.
- Native KWin Wayland input opened a real ZIP, navigated two folder levels,
  selected a file and displayed its known size, CRC32, method, path and date.
  Ctrl+F filtered the folder and Enter found matches elsewhere in the
  archive. Spectacle captured the browser and search views.
- Native data checks verified that dragging a pane wrote its new width to
  XDG settings, and that the opt-in reopen setting restored the archive in
  a new xxtract process. State tests cover ordering, removal, missing paths and
  raw-byte persistence for recents and Favorites.
- The native KDE file chooser opened directly in a fixture folder from the
  Favorites menu, selected the Readable archives filter, and omitted a plain
  text file beside the ZIP. Selecting the ZIP opened it as a real browser tab
  and wrote exactly that path to recents. The D-Bus request supplied the same
  initial directory and filter that the dialog displayed.
- Native Dolphin drops opened a real ZIP on the tab strip and showed
  “Not an archive” for a plain text file. GPUI also verifies that dropping
  on an open file list explains the currently unavailable edit capability
  without opening a new tab.
- The release 100k-entry TAR benchmark covered 10k directories. The engine
  built the tree after listing in 22–26 ms across two runs, and xxtract
  searched the archive in 5.3–5.5 ms. The browser renders a first page before filling in
  the rest of a large folder, and both the file list and folder tree are
  virtualized. On KWin, expanding a 10k-directory ZIP from its cached tree
  submitted an updated frame 4.4 ms after mouse release.
- Native KWin EIS input supplied 599 discrete Wayland wheel events to a
  100k-entry ZIP and advanced the first visible row from 0 to 1,313. The
  app submitted 303 buffers in 5.046 s, or 60.05/s, on a virtual 60 Hz
  output. The median inter-buffer gap was 16.56 ms and the 95th percentile
  was 18.05 ms. This measures client submissions paced by the virtual
  compositor, not presentation on a physical panel.

## Populated Main artboard comparison

Both captures are 1360 × 900 and compared at 1:1. The offline renderer
executes the checked-in artboard's sample data and Blackbird components.
The reference uses the app's 10 px CSD inset in place of the artboard's
decorative 24 px mat, without changing or scaling client-region styles.
The native fixture uses a 236 px folder pane because Firefox's content
minimum expands the populated artboard's sidebar to that width. The
application still defaults to 220 px as specified by the plan.

| Region border | Design and xxtract px | Axis |
|---|---:|---|
| Window top | 10 | y |
| Title / menu | 62 | y |
| Menu / tabs | 91 | y |
| Tabs / toolbar | 122 | y |
| Toolbar / body | 185 | y |
| List header / entries | 214 | y |
| Body / status | 861 | y |
| Window bottom | 889 | y |
| Folder pane / list | 246 | x |
| List / details pane | 1069 | x |

The ZIP fixture uses real metadata instead of reproducing the design's
illustrative encrypted RAR. Unsupported actions are disabled, and facts
the ZIP or engine cannot provide are shown as “—” or omitted for chips.
The fixture generator, offline renderer, and border check are in
`scripts/e2e/`.

## Tracked outside the M1 gate

- Test-result coloring needs the M3 integrity job. List/Thumbnails remain
  staged for M4. Archive-member Open and Extract become active in M2.
- Scroll evidence is for a virtual output. Higher refresh rates and the
  owner's physical panel have not been measured.
- The selected xc snapshot reports ZIP entries with Unix permission bits
  but no file-type bits as special files, as in some Python-created ZIPs.
  xxtract displays the engine's available per-entry metadata and does not
  reclassify them or make up aggregate totals. Fix the classification in xc.
