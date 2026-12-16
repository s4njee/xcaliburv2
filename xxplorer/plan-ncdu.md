# plan-ncdu.md — Disk Usage: a treemap view and a standalone app

A disk space analyser in the spirit of ncdu, WinDirStat, QDirStat and Filelight. It is built as
its own module and ships two ways:

1. **A view inside xxplorer.** "Analyze disk usage" on a folder or drive opens a Disk Usage tab
   next to the file tabs.
2. **A standalone app, `xxdu`.** It has its own window, desktop entry and app id, for when you
   only want to find what is eating a disk.

**The treemap is the centrepiece.** It shows the whole scanned tree as nested rectangles sized
by space used and coloured by file type, as WinDirStat does. An ncdu-style tree list and a
file-type legend sit beside it. All three share one selection, so a click anywhere highlights
the same item everywhere.

This file follows `plan.md`'s rules (AGENTS.md):
- Only `xx-ui` and `xxplorer` depend on GPUI or mkit.
- Everything else is headless and tested.
- Chrome colours come from the mkit theme.
- Filenames are bytes.
- `xx-ops` changes need fault-injection tests.

Decisions go in `plan.md` §11, and spike results in `spikes/<name>/RESULTS.md`.

---

## 0. Map

| Section | What it covers |
|---|---|
| §1 | Goal, users and non-goals |
| §2 | Module layout and crate rules |
| §3 | The scan engine (`xx-du`) |
| §4 | The data model: a compact node arena |
| §5 | **The treemap**: layout, colouring, cushions, rendering, interaction |
| §6 | The tree list (ncdu) and the file-type legend |
| §7 | Screen layout and the design |
| §8 | Actions: open, reveal, trash, delete, rescan |
| §9 | Integration with xxplorer, and the standalone `xxdu` app |
| §10 | Settings |
| §11 | Performance budgets |
| §12 | Testing |
| §13 | Completed milestones D0–D5 |
| §14 | Open questions |

---

## 1. Goal

- **Questions it must answer in seconds:**
  - "What is using my disk?"
  - "What can I delete?"
- **The answer shape:**
  - The treemap shows the shape of the whole tree at once: one huge video, a swarm of small
    cache files, a forgotten VM image.
  - The list gives exact numbers and ncdu's keyboard drill-down.
- **Who it's for:** the owner's machine, with an NVMe root of about 390 GB and several
  multi-terabyte arrays (raid6, backup, media at 8–30 TB). Scanning millions of files on spinning
  RAID is the normal case, not the edge case.
- **Non-goals for v1:**
  - Duplicate finding.
  - Live inotify updates of a whole scanned tree (too many watches; see §3.6).
  - Scanning as root (it comes later through the polkit helper, plan §5's "Root actions").
  - Remote scanning through SFTP or SMB. Mounted network shares can be scanned like any folder,
    but they are slow and marked as such.

## 2. Module layout

```
crates/
  xx-du/                 NEW, headless: scanner, node arena, aggregates, treemap layout,
                         cushion renderer (RGBA buffer), file-type classes, ncdu JSON
                         import/export. No GPUI. Fully unit-tested.
  xx-ui/src/diskusage/   NEW UI module, self-contained:
    mod.rs               DiskUsageView entity: owns a scan, the selection and the zoom root
    treemap.rs           the treemap element: draws xx-du's layout and cushion image,
                         hit-tests, hover and selection outlines, zoom animation
    tree_list.rs         ncdu-style tree list (virtualized uniform_list)
    legend.rs            file-type legend (WinDirStat's extension list)
    toolbar.rs           breadcrumb of the zoom root, size mode, rescan, filters
    actions.rs           open, reveal, trash and delete through xx-ops, copy path
  xxplorer/src/bin/xxdu.rs   NEW standalone binary: its own app id and window (§9.2)
```

**Why two pieces:**
- The scan engine and the treemap maths are pure algorithms. Headless, they can be
  property-tested and benchmarked.
- The UI module is the only place that knows about GPUI.
- `xx-ui/src/diskusage/` touches the rest of xx-ui only through a small interface:
  - a `TabContent` variant (§9.1);
  - an "Analyze disk usage" action;
  - the theme palette;
  - `crate::operations` for jobs.
- Nothing in `shell/` imports from it.

**Dependencies:**
- `xx-du` depends on `xx-core`, for byte-safe paths, `natural_cmp`, `format_size` and the S1
  hidden rules, and on `rustix`.
- It does not depend on `xx-ops`. Deleting goes through `xx-ops` from the UI, and the UI then
  tells `xx-du` to drop the subtree.

## 3. Scan engine (`xx-du`)

### 3.1 Walk

- **Threads:** a parallel directory walk on a pool of `min(32, 2 × CPUs)` threads (spike D0:
  ext4 on NVMe gains up to 32, ZFS on NVMe is flat from 8, spinning arrays gain up to 64).
- **Syscalls:** each worker opens a directory with `openat(O_DIRECTORY|O_NOFOLLOW)` and reads it
  with `getdents64` (rustix `RawDir`). It stats children with
  `statx(AT_SYMLINK_NOFOLLOW | AT_STATX_DONT_SYNC)` and asks only for `TYPE | SIZE | BLOCKS |
  INO | NLINK | MTIME`. On NFS or SMB, `DONT_SYNC` avoids a network round trip per file where
  the server allows it. Subfolders are opened relative to their parent's fd.
- **Ordering:** a worker sends a directory's batch to the aggregator *before* queueing its
  subfolders, so a parent always arrives before its children (D0 found the race).
- **Cancel** is checked per entry, not only per directory: one cold directory on the HDD pool
  took ~29 s to stat (D0).
- **Scheduling:** work is per directory, not per file, and stolen between workers (crossbeam
  deque or a simple shared injector). This avoids one thread stuck in a 500k-file folder while
  others idle: very large directories are split into child batches.
- **Same rules as `xx_core::info::dir_size`:**
  - Never follow symlinks.
  - Check `dev, ino` after opening a directory, so a swapped directory isn't scanned under the
    wrong name.
  - Count hard links as ncdu does (§4), in both sizes.
  - Keep going past unreadable directories, counting them.
- **Shared code:** `dir_size` can later be rebuilt on `xx-du`'s walker. That is a follow-up,
  not part of this plan.

### 3.2 What a scan records

For every file and directory, a node (§4) with:
- **Name:** bytes.
- **Kind:** file, directory, symlink, other, or error.
- **Sizes:** apparent size (`st_size`) and allocated size (`st_blocks × 512`).
- **mtime.**
- **Flags:** hidden (S1 rules), hard link (nlink > 1, counted once), mount point (other device,
  not entered by default), unreadable, excluded, and the sparse flag (allocated < apparent).
- **Directory totals:** each directory also gets its own size, item count and newest mtime,
  aggregated bottom-up as subtrees finish.

### 3.3 Options

| Option | Default | Meaning |
|---|---|---|
| `one_filesystem` | true | Don't cross into other filesystems, as `ncdu -x` does. Mount points show as unscanned boxes that can be scanned on request. **ZFS datasets of the same pool and btrfs subvolumes of the same filesystem count as one** (decided from `/proc/self/mountinfo`): each dataset has its own `st_dev`, and a device check stopped at 14 datasets under `/mnt/raid6` in D0. |
| `size` | `allocated` | `allocated` (disk usage, what frees space) or `apparent` (file lengths). Can be toggled live; both are stored. |
| `hidden` | follow S1 | Include hidden items using the S1 rules, or always include them. A disk analyser usually wants everything, so the default is *include*, with hidden items drawn translucent. |
| `exclude` | `[]` | Globs skipped entirely, as `ncdu --exclude` does. |
| `pseudo_fs` | skip | Never descend into `/proc`, `/sys`, `/dev` or `/run` when scanning `/` (they're other filesystems anyway, but are listed explicitly in case of bind mounts). |

### 3.4 Progress, cancellation, incremental results

- **Live results:**
  - The scan publishes a snapshot handle about every 100 ms: totals so far, the current path,
    directories done and queued, and errors.
  - The tree is usable while the scan runs: completed subtrees have final sizes, and running
    ones show partial sizes with a "scanning" stripe.
  - The treemap re-lays out on each publish, throttled (§5.6).
- **Cancel:** a cancel token stops the scan with a consistent partial tree. Unscanned
  directories are flagged `incomplete` and shown hatched.
- **Rescan:**
  - Rescanning a subtree replaces just that subtree's nodes and re-aggregates its ancestors.
  - "Refresh" rescans the root.

### 3.5 Snapshots and ncdu interop

- **Export:** a scan writes ncdu's JSON format (`ncdu -o`, format version 1.2).
- **Import:** ncdu export files load as a finished scan, so a scan of a server can be taken
  with `ncdu -o` and browsed in `xxdu --import FILE`.
- **Tests:** import and export round-trip, and fixtures from real `ncdu -o` output are tested.
- **Cache:**
  - The last scan of each root is cached in `~/.cache/xxplorer/du/`, compressed with zstd.
  - Reopening a big array shows the cached tree at once, with "Scanned 3 days ago · Rescan".
  - The cache is keyed by root path plus device id, and is never trusted for deletes: an
    action re-stats the target first (§8).

### 3.6 Staying current

- **No watches:** a whole-tree inotify watch would need a watch per directory, often
  hundreds of thousands, so it isn't done. Instead:
  - Deletions made through the view update the tree directly (§8).
  - The visible zoom root's own directory is watched with `xx-watch`. A change marks that
    subtree stale and offers to rescan it.
  - Coming back to a cached or old scan shows its age.

### 3.7 Faults (tested in §12)

The scan must handle each of these without crashing or losing track of the tree:
- Permission denied at the root and deep inside.
- A directory deleted or replaced mid-scan.
- A file growing during the scan.
- Symlink loops, which are never followed.
- Bind mounts and the same filesystem mounted twice.
- Names that aren't UTF-8, newlines in names, and 255-byte names.
- 100k entries in one directory.
- Depth over 1000.
- FUSE mounts that hang: a per-`statx` timeout via a watchdog that marks the mount
  unresponsive and skips it.
- Sparse files and reflinked (btrfs and xfs) files. Allocated size counts the extents seen by
  `st_blocks`; shared extents can't be detected cheaply, which is documented.

## 4. Data model: the node arena

Millions of nodes must fit in memory and lay out quickly, so there is no `Vec<Entry>` per
folder. Instead:

As built in D1 (`crates/xx-du/src/tree.rs`):

```
struct Node {            // 40 bytes
    name_off: u32,       // into a chunked byte arena; name_len below
    parent: u32,
    apparent: u64,       // the node's OWN sizes (a folder's own entry), as ncdu exports them
    allocated: u64,
    mtime: u32,          // seconds since 2000-01-01, saturating
    dir: u32,            // index into the folder table, or none
    name_len: u16,
    class: u8,           // file-type class (§5.3), computed once
    kind: u8,
    flags: u16,          // hidden, hard link, read error, excluded, other fs, removed, sparse…
}
struct DirInfo {         // 32 bytes, one per folder
    first: u32,          // range in a shared child-index list (4 bytes per node)
    count: u32,
    apparent: u64,       // everything below the folder, kept current as batches arrive
    allocated: u64,
    items: u32,
    newest: u32,
}
```

- **Why not contiguous children** (the first plan): an ncdu import meets a folder's children
  interleaved with their own subtrees, and a rescan grafts new nodes at the end, so neither
  can give a folder one contiguous run of node indices. A shared child-index list costs 4 bytes
  per node and serves the scanner, the importer and grafts alike. Children aren't stored
  sorted: `sorted_children` sorts on demand, for the size mode in use.
- **Own sizes and totals are separate,** because ncdu's format carries a folder's own size and
  rebuilds totals.
- **Hard links count as ncdu counts them:** a folder includes each hard-linked inode once,
  however many of its links it holds. Two folders that each hold a link both include it,
  and their common ancestors count it once. Groups of links (by device and inode) track which
  folders count them, updated as links arrive (so live totals are right) and on removal (a
  folder keeps the inode while it still holds another link).

- **Names:**
  - Stored once in a byte arena (chunked, 4 MiB chunks).
  - Full paths are built on demand by walking parents, so `PathBuf`s are never stored.
  - Bytes in, bytes out: no `to_str().unwrap()`.
- **Concurrency:** workers build per-directory child lists locally and hand them to a single
  aggregator thread that owns the tree; it calls the progress callback (about every 100 ms)
  with the tree, so D2 takes what it needs for a re-layout there. Nothing is re-packed.
- **Budget:**
  - 1M nodes under 80 MB including names. 10M nodes under 800 MB.
  - D0 measured 62–67 bytes per node on the owner's NVMe trees (75–92 on media datasets
    with long names), so small files are **not** aggregated in v1.
  - The arena is chunked (fixed 64 Ki-node chunks), so growing it never briefly doubles its
    memory as a `Vec` would.
- **Queries** (all headless and tested):
  - children sorted by the current size mode;
  - path of a node;
  - the node at a path;
  - top-N largest files under a node;
  - per-class totals under a node (for the legend);
  - subtree removal with ancestor re-aggregation.

## 5. The treemap

The treemap is the main view. It must be **right** (areas proportional to size), **readable**
(you can see the structure and pick out big items), and **fast** (millions of nodes, smooth
hover and zoom).

### 5.1 Layout algorithm

- **Squarified treemap** (Bruls, Huizing, van Wijk 2000): rectangles close to square, children
  laid out largest first. Children are already size-sorted (§4).
- **Determinism:** the layout is pure and headless (`xx_du::treemap::layout`). Given a node, a
  rectangle and a size mode, it returns rectangles. Equal inputs give an equal layout, and
  layouts are stable across sessions.
- **Bounding the work:**
  - Recursion stops when a rectangle falls below a minimum area (default 4×4 px at the current
    scale) or below one pixel in either dimension.
  - Everything smaller is merged into its parent's area, drawn as the parent's colour (in
    WinDirStat style, small files tint their folder).
  - The work is therefore bounded by pixels, not by node count: at most about `width × height
    / 16` rectangles.
- **Nesting:**
  - Each directory gets a 1 px inset border when it is at least 12 px wide, so folder
    structure reads at a glance.
  - Directories at least 80 px wide and 18 px tall also get a header strip carrying their
    name (Filelight and QDirStat style; it can be switched off).
- **Output:** a flat `Vec<Tile { node, rect, depth, is_dir, clipped }>` in paint order, plus a
  spatial index (a uniform grid) for hit-testing.
- **Tests:**
  - Total area equals the parent area to within 1e-3.
  - No overlaps.
  - Every tile lies inside its parent.
  - Aspect ratios stay within the squarified bounds on random inputs (proptest).
  - Degenerate cases: zero-size nodes, one giant child, 1M equal children, and the size mode
    switched mid-layout.

### 5.2 Size modes on the map

- **Area:** allocated size by default, apparent size with the toolbar toggle.
- **Sparse files:** an apparent-size view can show a sparse VM image as huge while allocated
  is small. Sparse files therefore get a dotted overlay in apparent mode.
- **Zero-size items** take no area and are only in the list.

### 5.3 Colour: file-type classes

- **Classes:** about a dozen, defined in `xx_du::classes`, with an "other" bucket:
  - video
  - audio
  - image
  - archive or package
  - disk image (iso, qcow2, vdi, img)
  - document
  - code
  - build output or cache (`target/`, `node_modules`, `.cache`, `*.o`)
  - executable or library
  - database
  - VM or container storage
  - other
- **How a file gets its class:**
  - Its MIME glob via `xx-desktop`'s `MimeDb` by extension only. It's fast, and sniffing
    millions of files isn't affordable.
  - A small extension table covers types MIME doesn't group well.
  - The class is computed once per file at scan time and stored in `Node.class`.
- **Two colour schemes:**
  - **By file type** (default): one hue per class from a palette that works in light and dark
    themes and avoids red/green confusion. A test in `xx-du` checks the lightness spread
    between hues and each hue's contrast against the map background in every theme.
  - **By age:** newest to oldest on a sequential ramp, to answer "what haven't I touched in
    years?".
- **Legend:** shared with §6.2. Hovering a legend row highlights all its tiles; clicking it
  filters the map to that class, dimming the rest.

### 5.4 Cushion shading

- **The look:** WinDirStat's cushions (van Wijk and van de Wetering's cushion treemaps) make
  nesting visible without heavy borders. Each tile is shaded like a pillow, lit from the top
  left, with the curvature accumulated per nesting level.
- **Rendering:**
  - Cushions are per-pixel, so they are rendered **headless into an RGBA buffer**
    (`xx_du::treemap::render(&layout, palette, scale) -> Vec<u8>`) on a background thread.
  - The UI shows that buffer as an image (`gpui::RenderImage`).
  - Buffers are exactly the map's device-pixel size, so the result is sharp at fractional
    scales.
- **Over the image, the UI draws:** selection and hover outlines, header-strip text, and the
  focus ring, all from the mkit theme.
- **Flat mode** is the same renderer with shading off (solid fills, 1 px borders), used when
  high contrast is on. It is **not** drawn as GPUI quads: D0 measured 1–2 µs per quad to
  paint, so a real map (about 40k tiles) would cost 35–80 ms per frame, and GPUI repaints the
  canvas on every hover. Quads are for overlays only.
- **Rendering cost (D0):** 6–7 ms at 1× and 20–25 ms at 2× for a 1600×1000 map in 8 horizontal
  bands on background threads. The image then costs nothing per frame (it stays in GPUI's
  sprite atlas; a 3200×2000 image fits).
- **One image at a time:** each re-render calls `window.drop_image` on the previous image,
  or the atlas grows by a full-window texture per scan update.
- **Tests:** the renderer is pure, so it gets golden-image tests for small fixed trees, which
  are cheap and catch shading regressions.

### 5.5 Interaction

| Input | Action |
|---|---|
| Hover | Tile outline; a tooltip with the name, size, % of parent and % of scan, items and modified date. The status line shows the full path. |
| Click | Select the tile. This selects the same node in the list (expanding to it) and its class in the legend. |
| Double-click a directory, or Enter | **Zoom in**: that directory becomes the map's root, animated (§5.6). The breadcrumb updates. |
| Back, Backspace, the mouse back button, or the breadcrumb | Zoom out. |
| Mouse wheel over the map | Zoom in or out one level toward the pointer's tile, as Filelight does. |
| Right-click | The same context menu as the list (§8). |
| Arrow keys | Move selection between tiles: spatially within the current level, and between levels with Ctrl+Up/Down. |
| Delete or Shift+Delete | Trash or delete the selection (§8). |

Keyboard and screen readers: the map is an `img`-role element whose accessible name gives the
root and top items. All of its information is also in the list, which is fully accessible
(plan §8.4). The map is never the only way to reach an item.

### 5.6 Live updates and animation

- **During a scan:**
  - The layout is recomputed at most every 250 ms on a background thread.
  - The new layout cross-fades in over 120 ms.
  - Large tiles mostly keep their place, because children stay sorted by size.
- **Zoom:** the zoom animation interpolates the zoomed tile's rectangle to the full map over
  150 ms, then swaps in the new layout. It respects reduced motion (no animation).
- **Resize:** a window resize re-lays out after a 60 ms debounce. Until then the old image
  is scaled.

## 6. The tree list and the legend

### 6.1 Tree list (ncdu)

- **Rows:** a virtualized list of the zoom root's children, sorted by size by default. Each row
  has:
  - name;
  - size;
  - a percentage bar (ncdu's `[#####     ]`, drawn as a thin bar in the class colour);
  - % of parent;
  - item count;
  - modified date.
- **Expansion:** rows expand in place (a tree), and Enter zooms, as ncdu's drill-down does.
  The list and the map always share the same root.
- **Sorting:** by size, name, items or modified, ascending or descending, with ncdu's `s`,
  `n`, `C` and `M` keys.
- **ncdu keys:**
  - arrows and `hjkl`;
  - `Enter` or `l` to drill down;
  - `Left` or `h` to go up;
  - `d` to delete (with confirmation, §8);
  - `r` to rescan the selection;
  - `a` to toggle apparent and allocated sizes;
  - `e` to toggle hidden items;
  - `i` for details;
  - `g` to cycle the bar, percentage and both.
- **Bindings:** all keys are rebindable actions in a `DiskUsage` key context, and listed in
  the B20 shortcuts sheet.
- **Largest files:** a second tab of the list shows the top 1000 largest files under the zoom
  root, flattened, for "just show me the big stuff".
- **Clean up:** a third tab lists build output and caches under the zoom root
  (`xx_du::devclean`, `docs/research.md` idea 6): one row per project and kind, named by the
  project's path, with its size, what it is and when the project was last touched (its newest
  file outside build output). Each row has a Trash button; its menu adds the project's own clean
  command when installed (`cargo clean`, `mvn clean`, `cmake --target clean`, `go clean`),
  confirmed like a permanent delete. Both act on all the row's folders after `xx_du::verify`.

### 6.2 File-type legend

- **Rows:** one per class (WinDirStat's extension list): swatch, class name, total size, % of
  the root, and file count. They are sorted by size.
- **Drill-down:** expanding a class shows its top extensions (`.mkv 210 GB`, `.mp4 34 GB`, …).
- **Interaction:** hover highlights the class on the map, and click filters (§5.3).

## 7. Screen layout

```
┌ toolbar: ◀ ▶ │ breadcrumb (zoom root) │ Allocated▾ │ Type▾ colours │ ⟳ Rescan │ ⋯ ─────┐
├──────────────────────────────────────────────────────────┬────────────────────────────┤
│                                                          │  Tree list                 │
│                                                          │  ▸ Videos     212 GB ████  │
│                    TREEMAP (≈ 65 % width)                │  ▸ .cache      41 GB █     │
│                                                          │  ▸ Projects    18 GB ▌     │
│                                                          │  ……                        │
│                                                          ├────────────────────────────┤
│                                                          │  Legend: ■ Video 220 GB …  │
├──────────────────────────────────────────────────────────┴────────────────────────────┤
│ status: Scanning… 1.2 M items · 431 GB · /home/u/.cache/… │ 3 unreadable │ 2.1 s       │
└───────────────────────────────────────────────────────────────────────────────────────┘
```

- **Split:**
  - The treemap takes the main area.
  - The list and legend share a resizable right column. It can be moved below the map in
    narrow windows, under 900 px wide.
  - The split is remembered.
- **Chrome:**
  - It uses xxplorer's own toolbar, status bar and mkit components (segmented control, select,
    breadcrumbs, progress).
  - Chrome colours come from the theme palette. In the "dark-chrome" theme, the map sits in
    the light content area like the file views do.
  - The map's own colours are data colours, which AGENTS.md allows. They are still checked
    against both theme backgrounds.
- **Design:**
  - Add `design/DiskUsage.dc.html` as the visual source of truth **before** the UI milestone
    (D2), and match it.
  - If the design system lacks a pattern (the treemap tile tooltip, for example), add it to the
    design first rather than inventing chrome in code.

## 8. Actions

Context menu on a tile or row:
- Open
- Open with ▸
- Show in xxplorer (reveal in a file tab)
- Open in terminal
- Copy path
- Properties
- Rescan this folder
- Exclude from scan (adds a glob for this session)
- Move to Trash
- Delete permanently…

**Safety (data safety beats speed, AGENTS.md):**
- **Before any action:**
  - The target is re-stat'ed.
  - If its `(dev, ino)` or size no longer match the scan, the action stops and offers a rescan
    of that subtree.
  - Cached scans (§3.5) are never acted on without this check.
- **Execution:**
  - Trash and delete go through `xx-ops` jobs, so they get the job engine's journal, progress,
    Plasma notifications and undo (trash only).
  - The tree is updated when the job reports success, per item. On partial failure, only the
    items that went are removed.
- **Confirmation:**
  - Permanent delete always confirms with the total size and item count.
  - Trash confirms only when the S8 confirmation setting says so.
- **Space:** "Free space" in the status bar is re-read after each job.
- **Trash and permanent delete:** on a removable or network mount where the trash isn't
  available, the menu says "Delete permanently" only, as file tabs do.

## 9. Integration

### 9.1 As a view in xxplorer

- **Tab content:**
  - A tab currently holds `Pane { browser: Entity<Shell> }`.
  - Add `enum TabContent { Files(Tab), DiskUsage(Entity<DiskUsageView>) }`, or a
    `PaneKind` inside `Pane`. Prefer `TabContent`: a disk usage tab has no split view and no
    folder history of its own.
  - Tab title: "Disk usage — ‹root name›", with a chart icon.
- **Entry points:**
  - View ▸ "Analyze disk usage" (Ctrl+Shift+U, confirmed against the keymap) for the current
    folder.
  - Folder and drive context menus ▸ "Analyze disk usage".
  - The sidebar's Devices entries ▸ "Analyze".
  - Properties ▸ size row ▸ "Analyze…".
  - The status bar's free-space text, when space is low (B-series low-space colour), becomes a
    link to "Analyze".
- **Reveal:** "Show in xxplorer" from the view opens or focuses a file tab with the item
  selected. It uses the same path as the `--select` argument.
- **Session:**
  - Disk usage tabs are saved with the session as their root and options only.
  - On restore, they show the cached scan (§3.5) with its age. They don't rescan by
    themselves.
- **D-Bus `Locations`:** disk usage tabs publish a line `du\t<root>\t<state>\t<bytes>\t<items>`,
  with state `scanning`, `done` or `cancelled`, so e2e scripts can wait on scans.

### 9.2 As a standalone app: `xxdu`

- **Binary:** `crates/xxplorer/src/bin/xxdu.rs`. It's a binary of the existing GPUI crate, so
  the "only xx-ui and xxplorer use GPUI" rule holds. It links `xx-ui` and opens a window
  containing just a `DiskUsageView`, with no sidebar and no file tabs.
- **Identity:**
  - App id `dev.xxplorer.DiskUsage`: its own taskbar entry, window class and single-instance
    D-Bus name `dev.xxplorer.DiskUsage`.
  - A second `.desktop` file, "Disk Usage", in the System category, with actions "Analyze
    Home" and "Analyze Root".
- **CLI:**
  ```
  xxdu [PATH]                 scan PATH (default: home)
  xxdu --import FILE.json     open an ncdu export
  xxdu --export FILE.json PATH   scan headless and write ncdu JSON (no window)
  xxdu --apparent | -x/--one-file-system | --no-one-file-system | --exclude GLOB
  ```
- **Reveal from the standalone app:** "Show in xxplorer" calls
  `org.freedesktop.FileManager1.ShowItems`, so it opens whatever file manager is the default.
  That's xxplorer on the owner's machine.
- **Shared settings:** both apps read `[diskusage]` from the same `config.toml` (§10), so
  they behave alike.

## 10. Settings

There will be a `[diskusage]` table in `config.toml` and a "Disk usage" section in the settings
pane. They are added to `backlog.md` as new S-items when D4 starts.

| Key | Default | Values |
|---|---|---|
| `size` | `"allocated"` | `allocated`, `apparent` |
| `one_filesystem` | `true` | bool |
| `hidden` | `"include"` | `include`, `follow` (S1 rules) |
| `exclude` | `[]` | globs |
| `colours` | `"type"` | `type`, `age` |
| `cushions` | `true` | bool (flat tiles when false; always flat in high contrast) |
| `labels` | `true` | directory header strips on the map |
| `min_tile` | `4` | px; smaller items merge into their folder |
| `cache_scans` | `true` | bool (§3.5) |
| `threads` | `"auto"` | `auto` (`min(32, 2 × CPUs)`, from D0) or a number |

## 11. Performance budgets

Release build on the owner's machine, measured in `spikes/du-scan` (D0), then kept as
`cargo bench` checks:

| What | Budget |
|---|---|
| Scan, ext4 on NVMe, warm, 1M files | ≤ 3 s (D0: 11.7 M items in 17.5–22 s = 520–670 k/s, at parity with ncdu `-t16`) |
| Scan, ZFS on NVMe, warm, 1M files | ≤ 5 s (D0: ZFS flattens at ~250 k items/s) |
| Scan, NVMe, cold cache, 1M files | ≤ 10 s (not yet measured: needs root to drop caches) |
| Scan, ZFS HDD pool, cold | Reported, not budgeted: D0 measured ~7 k items/s sustained (comics, 32 threads). A cold 1 M-file scan takes minutes, so the cache (§3.5) and a map that fills in live are what make it usable |
| First paint after starting a scan | ≤ 100 ms (empty map plus the scanning state) |
| Memory | ≤ 80 bytes/node including names (§4) |
| Treemap layout, 1M-node tree, 1600×1000 px map | ≤ 30 ms (bounded by the pixel limit, §5.1) |
| Cushion render, 1600×1000 px at 2× | ≤ 40 ms on a background thread |
| Hover hit-test | ≤ 0.1 ms (grid index) |
| Zoom animation | 120 fps (frame budget as in plan §8.1). D0: a static map and one re-uploaded every 250 ms both hold 144 fps on the owner's display |
| Re-aggregation after deleting a subtree | ≤ 5 ms for 1M nodes (walks ancestors only) |

## 12. Testing

- **`xx-du` unit tests:**
  - Walker on temp trees: every §3.7 fault.
  - Hard links counted once.
  - Mount boundaries, using `/proc` as a known other filesystem, as `fs.rs` already does.
  - Sparse files (`truncate -s`) for apparent vs allocated.
  - Names that aren't UTF-8.
  - Cancellation consistency.
  - Subtree rescan and removal.
  - ncdu JSON round trip, plus real `ncdu -o` fixtures (generated once and checked in, small).
- **Treemap:** layout properties (proptest, §5.1), cushion golden images, and the hit-test
  grid against brute force.
- **Fault injection:** the walker takes a `Fs` trait (real by default). Tests inject `EACCES`,
  `ENOENT` mid-walk, `ELOOP`, slow `statx` and `EIO`, as `xx-ops` does (plan §6.5).
- **xx-ui GPUI tests:**
  - Selection sync between map, list and legend.
  - Zoom and breadcrumb.
  - Keyboard (ncdu keys).
  - The delete flow updates the tree only after the job reports success.
- **e2e:** `scripts/e2e/du-*.sh` on the private headless labwc and bus, with fixtures built
  from sparse files so "large" trees cost nothing on disk:
  - The scan finishes, read through `Locations`' `du` line.
  - The treemap draws: screenshot plus chroma check on the map region.
  - Clicking the biggest tile selects it in the list, checked through `Locations`' selection.
  - Trash from the map frees the space, and Undo restores it.
  - `xxdu --export` matches `ncdu -o` on the same tree, compared by structure and sizes.
  - Never scan or delete outside the fixture directory. Never claim `FileManager1` on the
    owner's session (AGENTS.md).
- **Manual (owner-approved, short):** a KWin run with real input on the owner's arrays:
  scanning `/home` and one raid array, zooming, and trashing a test folder.

## 13. Milestones

Each milestone ends with a demo and its exit check, as plan §9 does.

### D0 — Spikes (3–4 days) — done 2026-12-01

**Outcome:** `spikes/du-scan/RESULTS.md` and `spikes/du-treemap/RESULTS.md`. The scan matches
ncdu's threaded speed, memory is under budget without aggregation, and the treemap is drawn as
a cushion image with GPUI quads only for overlays. Changes folded into §3.1, §3.3, §4, §5.4,
§10 and §11. On the owner's 144 Hz KWin display the image path holds 144 fps with no dropped
frames, including a new image uploaded every 250 ms during a scan. Still open: cold NVMe
timings (need root).

1. **`spikes/du-scan`:**
   - Walker strategies (`std::fs::read_dir` + `symlink_metadata`, `getdents64` + `statx`, with
     1/2/4/8/16 threads) on the NVMe root, `/home` and one raid6 array, warm and cold
     (`echo 3 > drop_caches` only with the owner's OK).
   - Record files/s and memory per node.
   - Decide the `threads = auto` policy and whether §4's small-file aggregation is needed.
2. **`spikes/du-treemap`:**
   - Squarified layout plus drawing 10k, 100k and 1M tiles in GPUI as quads, versus a
     background-rendered RGBA image, at 1× and 2×, while hovering.
   - Measure frame times and pick the rendering path (§5.4).
3. **Exit:** both `RESULTS.md` written. Budgets in §11 confirmed or revised in §11 of `plan.md`.

### D1 — `xx-du` core (1 week) — done 2026-12-01

**Outcome:** `crates/xx-du` (chunked arena, tree and queries, parallel scanner behind an `Fs`
trait, mount rules, classes, ncdu JSON) and a headless `xxdu` in `crates/xxplorer/src/bin`
(`--export`, `--import`, `--compare`).
- **ncdu:** `xxdu --export` of `/usr` and `ncdu -x -o` of `/usr` agree on every folder, size
  and flag (533,964 items; `xxdu --compare`). Our scan took 0.76 s.
- **Budgets (`cargo bench -p xx-du`, `XX_DU_BENCH_ROOT`):** `/mnt/nvme` (ext4 on NVMe)
  11.67 M items in 19.8 s (590 k/s) at 64.3 B/node; `~/Projects` (ZFS) 1.67 M items at
  220 k/s, 73.7 B/node.
- **Faults (§3.7), in `crates/xx-du/tests/scan.rs`:**
  - permission denied at the root and deep inside;
  - files vanishing mid-scan (not an error) and failing with EIO (an error);
  - folders deleted or replaced between listing and opening;
  - symlink loops;
  - names that aren't UTF-8, newlines, and 255-byte names;
  - 100 k entries in one folder;
  - depth 1,100;
  - a hung mount (skipped after the stall timeout, and the scan finishes without it);
  - other filesystems, kernel filesystems, and ZFS datasets of one pool;
  - cancel from progress.
- **Changes from the plan:** the data model (§4: own sizes, a child-index list, ncdu's
  hard-link rule); workers are detached threads, so a hung read never blocks the end; file
  classes come from an extension table plus folder context, with no `MimeDb`; `.ts` over
  4 MiB is video. Not done: folders deeper than `PATH_MAX` (4096 bytes of path) fail to open
  and are reported as read errors; ncdu `chdir`s to reach them.

- The crate, node arena, parallel scanner and options.
- Aggregation, queries, cancel, subtree rescan and removal.
- File-type classes, and ncdu JSON import and export.
- **Exit:**
  - Every §3.7 fault is tested.
  - `cargo bench` meets the scan and memory budgets.
  - `xxdu --export` (headless, no window yet) matches `ncdu -o` on `/usr`.

### D2 — The view in xxplorer: map and list (1–1.5 weeks) — done 2026-12-02

**Outcome:**

- **Design first:** `design/DiskUsage.dc.html`: the toolbar, the map with hover and selection
  outlines and the tooltip pattern, the list rows, and the status bar. The class colours are
  listed there as data colours.
- **`xx_du::treemap`:** the squarified layout over the real `Tree`, ported from spike D0.
  - It is bounded by pixels (4×4 px minimum, merged into the folder), with 1 px insets on
    folders.
  - The hit grid has `hit_index`, and `render_flat` paints a BGRA image.
  - `Class::rgb` gives the data colours.
  - Tests (`tests/treemap.rs`): area proportional to size, no sibling overlap, tiles inside
    their folder, the merge bound, and the hit grid against brute force at every 7×11 px.
- **`xx-ui/src/diskusage/`:**
  - **`model.rs`:** builds a `Snapshot` (tiles with names, the flat image, list rows with
    expansion) from a `Tree`. During a scan it is built on the scan's own thread every
    250 ms, or as soon as the view changes what it wants; after the scan, on a background
    task from the shared `Arc<Tree>`.
  - **`mod.rs`:** `DiskUsageView`.
    - The toolbar has zoom out/in, a breadcrumb of the zoom root, On disk/Apparent, and
      Rescan.
    - The map is the image plus hover and selection outlines and a tooltip. Click selects,
      double-click zooms, the wheel zooms one level toward the pointer, and the back button
      zooms out.
    - The list has expand, the class-coloured % bar, and selection kept in sync with the map
      (the list expands to the selected tile).
    - The status bar shows totals, the hovered or current path, unreadable items and the time.
    - Keys: arrows and `jk`, `Enter`/`l` zoom in, `Left`/`h`/`Backspace`/`Alt+Left` zoom out,
      `Right` expands, `a` toggles the size, `F5` rescans. They're listed in the shortcuts
      sheet under "Disk usage".
- **Tab (§9.1):** a disk usage tab keeps its hidden file pane at the scanned folder, rather
  than a new `TabContent` enum. The toolbar, sidebar and shortcuts keep working, and going
  somewhere else in the sidebar or header makes it a file tab again. Its title is "Disk usage
  — ‹name›".
- **Entry points:** Ctrl+Shift+U (the selected folder, else the one shown), the folder and
  background context menus, the ⋯ menu, and a drive's sidebar menu ▸ Analyze.
- **`Locations`:** `du \t root \t state \t bytes \t items \t zoom \t selection`.
- **The scanner's first report now comes after 40 ms** (then every 100 ms), so a map can be
  in within the 100 ms budget.
- **Checks:**
  - `scripts/e2e/du-view.sh` passes:
    - the scan finishes;
    - the first map arrives after 50 ms;
    - the map is in colour (mean saturation 0.55);
    - clicking the biggest tile selects it and the list expands to it;
    - double-click zooms, Backspace zooms out and selects the folder;
    - `Down`/`k` move between rows.
  - **On the owner's real home (release build, read-only):** the first map after 45 ms
    (473 tiles), then about 10 GB at 1 s and 15 GB at 2 s, with about 1 M items at 3 s.
- **Not done in D2:**
  - **Map:** §5.6's cross-fade and zoom animation (layouts swap in place), and arrow-key
    movement between tiles on the map (the list's keys move the shared selection).
  - **List:** ncdu's sort, delete, rescan-selection, hidden, details and bar-cycling keys
    (`s n C M d r e i g`), and the Largest files tab.
  - **Entry points:** Properties ▸ size ▸ Analyze, and the low-space link in the status bar.
  - **Session:** a disk usage tab is saved as a file tab at its root; restoring with the
    cached scan comes with §3.5's cache.
  - **The KWin manual run** (§12) is the owner's call.

- **Before any UI:** `design/DiskUsage.dc.html`.
- `TabContent::DiskUsage`, the entry points (§9.1), the toolbar and breadcrumb.
- The **treemap** in flat mode, with live scan updates, hover and tooltip, selection and zoom.
- The tree list with ncdu keys and selection sync. Status bar and `Locations` line.
- **Exit:**
  - "Analyze disk usage" on `~` shows a filling treemap within 100 ms.
  - Zooming and the list stay in sync.
  - `scripts/e2e/du-view.sh` passes.

### D3 — Treemap polish: colour, cushions and the legend (1 week) — done 2026-12-02

**Outcome:**

- **Rendering (`xx_du::treemap`):**
  - The layout carries each tile's cushion surface (van Wijk ridges, h 0.5, f 0.75), its time,
    and whether it gets a header strip. Folders at least 80 px wide and 54 px tall get one,
    18 px tall, and their children are laid out below it; the root never does.
  - One `render`, cushioned or flat (high contrast), takes a colour per tile and runs in
    horizontal bands on threads; bands give the same bytes as one thread (tested).
  - **Layout speed-up:** only children big enough for a tile are sorted. On the 1M-node bench
    that took layout from 28.8 ms to 10.8 ms.
- **Colours (§5.3):**
  - `MapPalette::new(dark, background)` has two class sets: the D2 hues on dark backgrounds,
    and darker variants on light ones (VM moves to olive to stay apart from Images).
  - The age scheme is a blue → teal → amber ramp by rank, with tied times sharing the middle.
    Dimming fades toward the background.
  - The view takes the palette from the theme the file views use (dark-chrome's map is
    light) and draws flat in high contrast; a theme change re-renders the map.
- **The view:**
  - Type / Age toggle, with an age key (dates of the oldest and newest drawn file).
  - Folder names and sizes on the header strips.
  - The legend: class, size, %, file count. Hover dims every other class, a click keeps only
    that class lit (click again to clear), and ▸ lists the top six extensions.
  - The list has Folders / Largest files tabs; Largest files shows the 1000 largest under the
    zoom root, with their folders.
- **Zoom animation:** zooming in grows the folder's tile to the whole map over 150 ms (eased).
  It's scaled by Plasma's animation speed (`AnimationDurationFactor`, now read from
  kdeglobals), and "Instant" turns it off.
- **Checks:**
  - **Golden images** (`tests/render.rs`, `tests/golden/*.png`, bless with `XX_DU_BLESS=1`):
    cushions dark at 1× and 2×, flat light, from a fixed ncdu-imported tree.
  - **Contrast:** classes and the age ramp (5 points) are ≥ 3:1 on dark and light
    backgrounds, and the classes are ≥ ΔE 12 apart (xx-du). xx-ui checks the backgrounds
    every theme choice actually resolves to, in both system appearances, dark-chrome and
    high contrast included.
  - **Budgets** (`cargo bench -p xx-du --bench treemap`, 1.05 M nodes): layout 10.3 ms
    (budget 30), render 3200×2000 on 16 threads 12.9 ms (budget 40), hit-test < 0.001 ms.
  - `scripts/e2e/du-view.sh` adds: the header strips name folders; a legend click dims the
    other classes (a video tile 64,100,139 → 22,30,40); Age recolours; Largest files lists
    film.mkv first.
- **Not done in D3:**
  - **Animation:** the 120 ms cross-fade on scan updates (GPUI's image painting has no
    opacity), and a zoom-out animation; the zoom-in animation is only exercised by the e2e
    (no crash, correct result), not inspected frame by frame.
  - **Accessibility:** no keyboard access to the legend yet.

- File-type colours and the age scheme.
- Cushion rendering (headless renderer plus the image path) and header strips.
- The legend with highlight and filter, and the largest-files tab.
- Zoom and update animations.
- **Exit:**
  - Golden-image tests pass.
  - Colours pass contrast checks in light, dark, dark-chrome and high contrast.
  - The §11 layout and render budgets are met on a 1M-node tree.

### D4 — Actions and settings (1 week) — done 2026-12-02

**Outcome:**

- **Context menu** (right-click a tile or row, Shift+F10, Menu key):
  - Open (a folder zooms in), Open with ▸ (the file view's app list, with icons), Show in
    xxplorer (a file tab with it selected), Open in terminal, Copy path, Properties;
  - Rescan this folder, Skip in this session's scans;
  - Move to Trash (Delete), Delete permanently… (Shift+Delete).
  - An occluding backdrop, as the shell has, stops a menu click from also landing on the tile
    beneath.
- **Re-check before acting (`xx_du::verify`):**
  - The tree keeps no inode per node (40 bytes a node), so a fresh `lstat` must match kind,
    modified time, a file's length, and a folder's device.
  - On a mismatch nothing happens. The status bar says why, for example "“album.flac” was
    modified after the scan. Rescan its folder first."
  - Delete re-checks again after its confirmation.
- **Trash and delete:**
  - Trash goes through `xx_ops::UndoHistory::trash`, the same journal and undo as the file
    view, so Ctrl+Z in the tab undoes it and rescans where things came back.
  - Delete permanently confirms with the size and item count, then runs `ErasePlan`.
  - The tree drops only the paths that are really gone (checked afterwards), re-aggregating
    their ancestors.
  - Totals, the map, `Locations` and free space (now in the status bar) update.
- **Rescan this folder:** a background scan of that folder, grafted into the tree.
- **Skip:** a path glob for this session's later scans; the item leaves the map now.
- **Scan cache (`xx_du::cache`):**
  - The last finished scan of each root is kept as a zstd-compressed ncdu export in
    `~/.cache/xxplorer/du/`, keyed by the root's path and device and written atomically.
  - A new tab for that root shows it at once ("scanned 3 days ago · Rescan for a fresh
    scan"), with state `cached` in `Locations`, and doesn't rescan by itself.
  - Times survive the export, so the re-check still works on cached trees.
- **Settings:** all ten `[diskusage]` keys (`xx_core::config::DiskUsagePrefs`), and a "Disk
  usage" tab in Settings for nine of them (threads stays a file key). Shading, labels and
  smallest tile apply live; size and colours are a new tab's starting choices. The settings
  backlog gains S42–S46 (S42–S45 done).
- **Checks:**
  - **Exit, fault injection:** `xx-du/tests/verify.rs`. A file grown, rewritten at the same
    length, deleted, swapped for another, or replaced by a folder, and a folder gaining an
    entry, are all refused.
  - **Exit, e2e** (`scripts/e2e/du-view.sh`): the map's menu ▸ Move to Trash on film.mkv
    takes the total from 46.3 MB to 21.1 MB and the file is in the Trash; Ctrl+Z brings it and
    the total back. A file changed after the scan is refused and stays. Closing and reopening
    shows the cached scan with its age. The Disk usage settings tab lists its rows.
  - `xx-du/tests/cache.rs`: round trip, keyed by root, a damaged file is ignored.
  - `xx-core`: `diskusage_table_reads_and_saves`.
- **Different from §8 and not done:**
  - Trash and delete run directly, as the file view's Delete does, not as job cards. There's
    no progress card or Plasma notification for them yet.
  - Trash doesn't ask first (S8, which would decide that, doesn't exist yet: S46).
  - On a mount without a Trash, the menu still offers Move to Trash, as file tabs do today; it
    fails with xx-ops' message.
  - §3.6's watch of the zoom root's folder isn't in yet.

- The context menu, re-stat safety and trash/delete through `xx-ops` with undo.
- Tree updates on job results, and the scan cache.
- `[diskusage]` settings, the settings pane section, and the new S-items in the settings
  backlog.
- **Exit:**
  - Trashing from the map frees space and Undo restores it (e2e).
  - The fault-injection test of a target changed between scan and delete passes.

### D5 — `xxdu` standalone app and release (3–4 days) — done 2026-12-02

**Outcome:**

- **`xxdu` window** (`xx-ui/src/diskusage/standalone.rs`):
  - App id `dev.xxplorer.DiskUsage`, the same client-side frame as xxplorer's windows, and a
    slim title bar (drag area and window buttons) over the `DiskUsageView`.
  - "Show in xxplorer" and Properties call `org.freedesktop.FileManager1`
    (`xx_sys::dbus::file_manager_show`), so they go to whichever file manager owns it.
- **Single instance:** `dev.xxplorer.DiskUsage` at `/dev/xxplorer/DiskUsage`, interface
  `dev.xxplorer.DiskUsage1`. A second launch forwards the root and scan options and exits.
  `Analyze(path)` opens a window with the shared settings. `Locations` gives each window's
  `du` line for scripts. `XXDU_MULTI_INSTANCE` opts out.
- **CLI:**
  - `xxdu [--apparent] [-x|--no-one-file-system] [--exclude GLOB]... [PATH]` opens a window.
    The options override `[diskusage]` for that view (`diskusage::Overrides`).
    Explicit filesystem or exclusion flags start a fresh scan and leave the shared cache alone.
  - `--import FILE.json` opens an ncdu export in a window, state `imported`, no scan.
  - `--export` is unchanged; D1's text summary moved from `--import` to `--summary`;
    `--compare` is unchanged.
- **Desktop:** `assets/dev.xxplorer.DiskUsage.desktop` ("Disk Usage", System; actions Analyze
  Home and Analyze Root; passes `desktop-file-validate`), and a treemap app icon at every
  hicolor size. `scripts/install-local.sh` installs and uninstalls both apps.
- **Docs:** `docs/disk-usage.md` (opening, reading the map, keys, actions, settings, ncdu) and
  `docs/man/xxdu.1`. The disk usage keys were already in the B20 sheet under "Disk usage".
- **Checks:** `scripts/e2e/xxdu-standalone.sh` passes on a private labwc and bus:
  - the window's app id and title are `dev.xxplorer.DiskUsage` and "Disk usage — data";
  - the scan finishes;
  - the map's menu ▸ Show in xxplorer reaches xxplorer through FileManager1, which shows
    `videos/` with film.mkv selected (xxplorer owns FileManager1 on that private bus only);
  - a second launch opens its window in the running instance and exits;
  - a forwarded exclusion still applies when the shared cache already has a scan;
  - `--import` opens a window "from an ncdu export".
- **Installed and checked on KWin (2026-12-02):**
  - `scripts/install-local.sh` (no `--default`) installed both apps. KRunner lists "Disk
    Usage" with its icon; Enter starts `~/.local/bin/xxdu`, which owns
    `dev.xxplorer.DiskUsage`. KWin reports the window's desktop file name as
    `dev.xxplorer.DiskUsage` and its caption as "Disk usage — sanjee".
  - Home (1.6 TB, 16,083,361 items) scanned in 74 s at about 2.1 GB resident; reopening it
    loaded the cache, state `cached`, in under a second.
  - Fixed from that run: the legend's file counts wrapped over their neighbours. Counts in
    the legend are now short ("438 k files", "1.6 M files"); the status bar groups
    thousands ("16,083,361 items"); one file reads "1 file" (`xx_core::format_count`,
    `format_count_short`).
  - Seen, not changed: game data (`.pak`, `.ucas`, `.utoc`) falls in Other, 961 GB (60 %)
    of this home. Chains of one-child folders (`.local/share/Steam/steamapps/common`) each
    take a header strip.
  - Show in xxplorer by real input, rerun with the owner away: `xxdu ~/Projects/xxplorer/docs`,
    right-click an image tile ▸ Show in xxplorer. The owner's default file manager is Dolphin,
    so FileManager1 started `dolphin --new-window --select …`, which opened `docs/screens`
    with that PNG selected. (The first attempt was stopped by `drive.py`'s guard when focus
    moved to other windows; no input reached them.)
  - The item said "Show in xxplorer" though Dolphin answered. In `xxdu` it now reads "Show
    in file manager" (`DiskUsageView::standalone`); the tab in xxplorer keeps "Show in
    xxplorer".
- D5's exit is met.

- `xxdu` binary, app id, `.desktop` file and actions, CLI and import.
- `scripts/install-local.sh` installs both apps.
- B20 shortcuts sheet entries. Docs: a section in `docs/` and a man page stub.
- **Exit:**
  - `xxdu` launches from the Plasma launcher as its own app.
  - "Show in xxplorer" reveals through `FileManager1`.
  - The KWin manual check is done with the owner.

## 14. Open questions

1. **Shortcut:** Ctrl+Shift+U for "Analyze disk usage" in xxplorer? It must not clash with the
   Dolphin keymap preset. Check during D2.
2. **Startup:** should `xxdu` start a scan right away on its default (home), or show a picker
   of places and drives with their usage bars, as Filelight's start page does?
   *Recommendation:* the picker, because a surprise scan of a 20 TB array is unwelcome.
3. **Size mode default:** allocated or apparent? *Recommendation:* allocated, which is what
   frees space and matches `du`, with apparent one click away.
4. **Btrfs and ZFS:** compression and shared extents make "space freed by deleting X" differ
   from allocated size. Show a note on those filesystems in v1. Exact accounting (via
   `btrfs filesystem du`-style queries) is a §11 "later" item.
5. **Root scans:** scanning `/` as the user leaves many directories unreadable. Show the count
   prominently with "Scan as administrator" greyed out, pointing at the polkit work in
   plan M8.
