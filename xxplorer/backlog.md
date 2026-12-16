# xxplorer backlog

xxplorer is a file manager in Rust on GPUI and mkit. It runs on Linux (KDE Plasma first) and on the Mac, and a Windows port is planned. This backlog also covers its companions: Disk Usage (`xxdu`), the Disk Imager, Extract and Convert.

Consolidated 2026-12-15 from [polish-backlog.md](../docs/legacy/xxplorer/polish-backlog.md), [backlogv2.md](../docs/legacy/xxplorer/backlogv2.md), [settings-backlog.md](../docs/legacy/xxplorer/settings-backlog.md), [share-backlog.md](../docs/legacy/xxplorer/share-backlog.md), [phone-backlog.md](../docs/legacy/xxplorer/phone-backlog.md), [backlog-convert.md](../docs/legacy/xxplorer/backlog-convert.md), [backlog-mac.md](../docs/legacy/xxplorer/backlog-mac.md) and [backlog-windows.md](../docs/legacy/xxplorer/backlog-windows.md). Those files keep the full reasoning, measurements and completion logs; this file is the one to update.

It also has a row for each open story in the plans, which stay where they are: [plan.md](plan.md), [plan-extract.md](plan-extract.md), [plan-imager.md](plan-imager.md) and [plan-ncdu.md](plan-ncdu.md). Decisions still go in the plan's [decision log](plan.md#11-decision-log). [docs/research.md](docs/research.md) is a list of ideas with nothing scheduled, so it is not repeated here.

UI features and improvements to the window, views, menus and palette have their own file, [backlog-ui.md](backlog-ui.md), at the owner's request. It holds only ideas that have no row here.

## How to read it

- **Platforms are scheduled separately.** The first epics are for Linux or for every platform. Then come phones from Linux, `macOS:` epics and `Windows:` epics.
- **P** is the source's priority, P0 to P3, and `—` where it gave none. In the Linux backlogs P0 means "decide first". On the Mac P0 is a risk to data, or something that blocks other work. On Windows it is a gate: P0 Alpha, P1 Beta, P2 parity.
- **Size** is the source's, and the scales differ. On the Mac, S is up to a day, M a few days, L a week or more. In Convert and Windows, S is up to 3 days, M 2 weeks, L 4 weeks, XL more. The other sources give none.
- **Status** is `open`, `partial` (the row says what is left) or `new` (added in this consolidation). It was checked against the code on 2026-12-15, uncommitted work included. Nothing was built or run. Much Mac work is `partial` only because its check needs a person at the Mac.

IDs are the source's own. A prefix is added where two sources use the same ID, or where a plan gives none:

| IDs here | Source |
|---|---|
| `B1` … `B27`, `V1` … `V23`, `S1` … `S46` | Polish, backlog v2 and settings |
| `N0` … `N19`, `PH0` … `PH16` | Shares and phones |
| `CV-001` … `CV-1205` | Convert |
| `MAC-…`, `WIN-…` | Mac and Windows stories, as written there. `MAC-N1` is not `N1` |
| `CV-DEC1` …, `MAC-DEC1` …, `WIN-DEC1` … | Decisions, called `D1` … in all three. `MAC-D1` and `WIN-D01` are stories |
| `DU-D0` … `DU-D5`, `EXT-E0` … `EXT-E5`, `IMG-I0` … `IMG-I5` | Milestones of the Disk Usage, Extract and imager plans (`D0`, `E0`, `I0` there) |
| `PLAN-M4`, `PLAN-R5`, `PLAN-Q1` | Milestones, risks and questions of plan.md (`M4`, `R5`, `Q1` there) |
| `PLAN-` `DU-` or `EXT-` with a word | Plan items that have no ID there |
| `XXPLORER-N1` … | New here |

## Next

The sources each have their own order, one per platform. This one puts safe daily use on the two platforms in use before new features, and new features before the Windows port. The Windows branch is last but has a cost in waiting: the tree moves away from it every day.

1. **PLAN-M7, with PLAN-M4, PLAN-M6 and PLAN-KWIN**: the dogfood run, in one sitting with a USB drive. Making xxplorer the default waits for it, and only the owner can do it.
2. **MAC-T1 and MAC-T2**: a Mac job in CI. The Mac backlog puts it first so that fixes are checked as they land, and dozens have landed without it.
3. **MAC-N5 and XXPLORER-N4**: finish SFTP on the Mac, which is half written, and clean up dead mounts on both systems.
4. **MAC-P1 and MAC-P6**: a stable signature and folders of its own. Until then each rebuild can ask for permissions again.
5. **An hour at the Mac**: the grouped checks under "look, search and Finder features" and "files and cloud folders", then MAC-E1 and MAC-E2 with a real stick. Their rows say what was not yet checked on a screen.
6. **MAC-H5, MAC-H4, MAC-H2 and MAC-N3**: quit safely, stay awake, notify, and handle wake. All are small, and the first protects running copies.
7. **V1, V2, V3 and V4**: the first group in backlog v2's order. V3 only needs its Linux menu and key.
8. **S29**: search in Settings, before the P2 settings fill the pane.
9. **IMG-I2, then IMG-I3**: the Flash view. The engine is done on both systems, and three platforms wait for the view.
10. **XXPLORER-N6**: port the old Windows branch, if the owner still wants Windows. It has work on 27 of the first gate's 44 stories.

After these: PH0 (needs the owner's iPhone), N16 for NFS writes, and V5.

## Open work

### Daily-driver gate

Aim: xxplorer is the owner's default file manager. Everything here needs the real session, real drives or the owner.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| PLAN-M7 | Run the dogfood checklist on Plasma, then make xxplorer the default. | Every v1 row of the plan's §5 passes, the §8.1 budgets are met, and Dolphin could be removed without loss. | — | — | partial: everything it needs is built. The run log in [docs/dogfood.md](docs/dogfood.md) is empty, and only the owner can switch the default | [plan M7](plan.md#m7--search-tags-recents-settings-switch-the-default-2-weeks), [parity checklist](plan.md#5-dolphin-parity-checklist-the-daily-driver-gate) |
| PLAN-M4 | Kill xxplorer in the middle of a large copy to a USB drive, and resume. | A 50 GB mixed copy stopped with `kill -9` resumes cleanly. | — | — | partial: the same kill and resume passes on tmpfs. Needs a USB drive | [plan M4](plan.md#m4--file-operations-3-weeks--the-critical-milestone) |
| PLAN-M6 | Check removable drives and LUKS by hand. | Mount, unlock, unmount, eject and the "safe to remove" notice work on real drives. | — | — | partial: built and tested against a fake udisks2 | [plan M6](plan.md#m6--devices-network-archives-properties-service-menus-3-weeks), [polish B5](../docs/legacy/xxplorer/polish-backlog.md#p1--daily-friction) |
| N0, PLAN-R6 | Try SMB and NFS against the owner's NAS, `mars`. | Both protocols are measured on `mars`, and the server-drop tests pass on the kernel clients. | — | — | partial: N0's spike is done on loopback servers. `mars` did not resolve from this machine | [share N0](../docs/legacy/xxplorer/share-backlog.md#p0--decide-before-building), [plan R6](plan.md#10-risks-and-open-questions) |
| PLAN-KWIN | Finish the checks that a headless compositor can't do. | Cursors (B18), drag and drop next to Dolphin (B9) and job cards in Plasma's tray (B5) look right on KWin; the dropped-SFTP step of `polish-b7-errors.sh` (B7) passes; 1.25× scaling (PLAN-R9) and activation at Medium and High focus protection (PLAN-R10) work. | — | — | partial: all built and tested headless | [polish B5, B7, B9](../docs/legacy/xxplorer/polish-backlog.md#p1--daily-friction), [B18](../docs/legacy/xxplorer/polish-backlog.md#p2--the-finish), [plan R9, R10](plan.md#10-risks-and-open-questions) |

### Navigation, tabs and windows

Aim: the path bar and tabs do what Finder's, Explorer's and Dolphin's do.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| V1 | Let the path bar take drops and be dragged. | A file dropped on a crumb moves or copies there; a held drag springs the crumb open; dragging a crumb or the folder icon drags the folder; the empty strip still moves the window. | P1 | — | partial: on the Mac the folder icon drags the folder (MAC-A9). Crumbs do nothing yet, and Linux has none of it | [backlog v2 V1](../docs/legacy/xxplorer/backlogv2.md#p1--everyday-gaps) |
| V4 | Offer Show Original and Open File Location wherever they make sense. | Every result list opens an item's folder with it selected (Ctrl+Alt+R); symlinks have Show Original; a broken link can be removed or repointed, with undo. | P1 | — | partial: the Mac has Show Original for aliases and links, and My Computer has Open file location. Linux menus, other result lists and repointing a symlink are left | [backlog v2 V4](../docs/legacy/xxplorer/backlogv2.md#p1--everyday-gaps) |
| V5 | Duplicate tabs and move them between windows. | The tab menu has Duplicate, Move to new window and Merge all windows; a tab dragged out opens a window with its history, view and selection; a tab can be dropped on another window. | P1 | — | open | [backlog v2 V5](../docs/legacy/xxplorer/backlogv2.md#p1--everyday-gaps) |
| S11 | Choose a full path in the title bar, and a location bar that is always editable. | Both apply to open windows, and completion still works. | P2 | — | open | [settings S11](../docs/legacy/xxplorer/settings-backlog.md#p2--a-complete-pane) |
| S13 | Choose the size of new windows. | New windows use the last or the default size; session restore is unaffected. | P2 | — | open | [settings S13](../docs/legacy/xxplorer/settings-backlog.md#p2--a-complete-pane) |

### File operations and menus

Aim: every common action is one step away, undoable, and never loses a file.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| V2 | Add Copy to ▸ and Move to ▸. | Each lists the other pane, Home, pinned places, the last five destinations and Choose folder…; the result is an undoable job; read-only shares are left out. | P1 | — | open | [backlog v2 V2](../docs/legacy/xxplorer/backlogv2.md#p1--everyday-gaps) |
| V3 | Offer New Folder with Selection on Linux. | A menu item, and Ctrl+Alt+N in the Finder keymap, move the selection into a new folder and start renaming it; one undo reverses it. | P1 | — | partial: the action and its one-step undo work, and the Mac has both menu and key (MAC-S13). On Linux no menu, key or palette entry reaches it (`crates/xx-ui/src/about.rs`, `ONLY_ON_MAC`) | [backlog v2 V3](../docs/legacy/xxplorer/backlogv2.md#p1--everyday-gaps) |
| XXPLORER-N1 | Copy a folder that its owner can't write to. | Copying a read-only folder works on Linux and the Mac, and the copy keeps the mode. | — | — | new | [Mac backlog, MAC-F1 as built](../docs/legacy/xxplorer/backlog-mac.md#f--files-and-data-safety): the publishing rename needs write permission on the folder, so the copy fails. "Not specific to the Mac." |
| XXPLORER-N2 | Keep a note when a move on exFAT or FAT claims a name. | After a crash between the claim and the rename, resuming finishes the move with no empty file and no conflict. | — | — | new | [Mac backlog, MAC-F14 "Found, not fixed"](../docs/legacy/xxplorer/backlog-mac.md#f--files-and-data-safety): conversions have the note, moves don't. Nothing is lost today. |
| V14 | Compare conflicts side by side. | With three or more, Compare… lists pairs with thumbnails, size and date; check boxes keep either or both; `xx-ops` tests cover mixed decisions. | P2 | — | open | [backlog v2 V14](../docs/legacy/xxplorer/backlogv2.md#p2--what-makes-it-feel-finished) |
| V15 | Redo the last undone file operation. | Ctrl+Shift+Z repeats it if nothing it touches has changed, and otherwise says what changed and does nothing. | P2 | M | done 2026-12-15: `xx-ops/src/redo.rs`; Ctrl+Shift+Z (⇧⌘Z), Edit ▸ Redo on the Mac, the palette. Copy, move, rename, new items, Move to Trash, compress and extract; a conversion says it can't be redone. One level: the last Undo, until something new is done. `tests/redo.rs`, `scripts/e2e/v15-redo.sh` | [backlog v2 V15](../docs/legacy/xxplorer/backlogv2.md#p2--what-makes-it-feel-finished) |
| V16 | Add Set as wallpaper and Print. | Images can be set as Plasma's wallpaper, with no duplicate of a service menu; PDFs, images and text print through the desktop portal. | P2 | M | done 2026-12-15: the file menu's Set as Wallpaper (one picture, on Plasma, `plasma-apply-wallpaperimage`; not shown when a service menu already sets wallpapers) and Print… (one PDF, picture or text file, through the portal's print dialog; pictures and text are laid out as a PDF first). Linux only. `xx-desktop/src/wallpaper.rs`, `xx-sys/src/print/`, `scripts/e2e/v16-wallpaper-print.sh` | [backlog v2 V16](../docs/legacy/xxplorer/backlogv2.md#p2--what-makes-it-feel-finished) |
| V22 | Show transfer details. | A job card expands to a speed graph, the current file and the items and bytes left. | P3 | — | open | [backlog v2 V22](../docs/legacy/xxplorer/backlogv2.md#p3--after-10) |
| B22 | Share from Linux. | Files can be sent by email or Plasma's Purpose targets, through service menus where possible. | P3 | — | partial: Send to ▸ covers KDE Connect and Bluetooth, and the Mac has its share sheet (MAC-S6) | [polish B22](../docs/legacy/xxplorer/polish-backlog.md#p3--later) |
| S9 | Apply Dolphin's Trash limits. | `ktrashrc` sets age and size limits per Trash folder; expiry runs through `xx-ops` with fault tests; chosen mounts can skip the Trash. | P2 | — | open | [settings S9](../docs/legacy/xxplorer/settings-backlog.md#p2--a-complete-pane) · Needs a decision in the plan first, because the file is shared. |
| S21 | Choose how rename starts. | Inline or dialog, and stem or whole name selected, apply in all views. | P2 | — | open | [settings S21](../docs/legacy/xxplorer/settings-backlog.md#p2--a-complete-pane) |
| S22 | Choose what a drop does. | Menu, move, or Explorer's same-disk rule; spring-loading can be turned off and its delay set. | P2 | — | open: spring-loading is always on | [settings S22](../docs/legacy/xxplorer/settings-backlog.md#p2--a-complete-pane) |
| S34 | Choose what the context menu shows. | Every built-in item and service menu has a switch; Dolphin's `kservicemenurc` is honoured. | P2 | — | open | [settings S34](../docs/legacy/xxplorer/settings-backlog.md#p2--a-complete-pane) |
| PLAN-PATTERN | Select by pattern (Ctrl+S). | — | — | — | open | [plan M8](plan.md#m8--10-polish-and-later-items) |
| PLAN-TERM | Embed a terminal panel (F4) that follows the folder. | — | — | — | open | [plan §6.11](plan.md#611-embedded-terminal-later) |
| PLAN-ADMIN | Do file operations as administrator through polkit. | — | — | — | open | [plan M8](plan.md#m8--10-polish-and-later-items) · N16's mount helper is the first piece. |

### Views and columns

Aim: each folder looks the way its contents ask for, and the choice lasts.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| V7 | Finish Gallery view. | The details pane with its actions sits beside the large preview. | P2 | — | partial: Ctrl+4 and the strip shipped, and the mode is kept per folder. The strip stays on the right, as the owner asked. Linux has no details pane or actions; the Mac has an actions bar (MAC-Q5) | [backlog v2 V7](../docs/legacy/xxplorer/backlogv2.md#p2--what-makes-it-feel-finished) |
| V8 | Set a folder's icon or colour. | Properties sets and resets it in Dolphin's `.directory` format; every view and the sidebar show it; nothing is written on read-only shares. | P2 | — | partial: the Mac shows custom icons (MAC-A10). Nothing sets one, and Linux doesn't show them | [backlog v2 V8](../docs/legacy/xxplorer/backlogv2.md#p2--what-makes-it-feel-finished) |
| V11 | Filter from the column headers. | A header menu lists the values or ranges present, with counts; filters combine, show as a chip, survive a refresh and end on navigation. | P2 | — | open | [backlog v2 V11](../docs/legacy/xxplorer/backlogv2.md#p2--what-makes-it-feel-finished) |
| PLAN-TREE | Expand folders in place in List view. | — | — | — | open | [plan §5](plan.md#5-dolphin-parity-checklist-the-daily-driver-gate), [settings S17](../docs/legacy/xxplorer/settings-backlog.md#p2--a-complete-pane) |
| S4 | Show item counts or sizes for folders. | Sizes are computed in the background, cached and cancellable; sorting uses what is shown; shares are never walked unless allowed. | P2 | M | done 2026-12-15: `[files] folder_size` = `items` (default), `size` or `none`, in Settings ▸ View; the Size column and the icon view's line follow it, and so does sorting by Size. Sizes are cached per folder until it changes (F5 measures again), stop when the folder is left, and skip shares unless Thumbnails on shares is on. `xx-core/src/folder_size.rs`, `xx-ui/src/shell/folder_sizes.rs`, `scripts/e2e/s4-folder-size.sh` | [settings S4](../docs/legacy/xxplorer/settings-backlog.md#p2--a-complete-pane) |
| S5 | Choose size units. | Plasma's, decimal or binary, in the list, status bar, Properties, jobs and preview. | P2 | — | partial: the Mac follows Finder (MAC-A17). Linux has one fixed format | [settings S5](../docs/legacy/xxplorer/settings-backlog.md#p2--a-complete-pane) |
| S6 | Choose date and time formats. | Locale, ISO or a pattern, with a 24-hour choice, wherever absolute dates show. | P2 | — | open | [settings S6](../docs/legacy/xxplorer/settings-backlog.md#p2--a-complete-pane) |
| S7 | Choose how permissions read. | Symbolic, numeric or both, in the column and Properties. | P2 | — | open | [settings S7](../docs/legacy/xxplorer/settings-backlog.md#p2--a-complete-pane) |
| S15 | Choose between per-folder and global views. | Switching keeps the per-folder entries; "apply to all" and "forget all" exist, and forgetting can be undone in the session. | P2 | — | partial: "Use these settings for all folders" is in the View menu. Applying to sub-folders and the reset are left | [settings S15](../docs/legacy/xxplorer/settings-backlog.md#p2--a-complete-pane) |
| S16 | Choose the default view for new folders. | Mode, zoom and columns apply to folders with no saved view. | P2 | — | open | [settings S16](../docs/legacy/xxplorer/settings-backlog.md#p2--a-complete-pane) |
| S17 | Choose default columns in Settings. | The pane's list and the header menu stay in step, and columns can be reordered by drag. | P2 | — | open | [settings S17](../docs/legacy/xxplorer/settings-backlog.md#p2--a-complete-pane) |
| S18 | Choose how many lines an icon's name gets. | One to four lines; a selected item shows its full name. | P2 | — | open | [settings S18](../docs/legacy/xxplorer/settings-backlog.md#p2--a-complete-pane) |
| S25 | Choose when selection check marks show. | Always, never, or in single-click mode, the same in all views. | P2 | — | open: single-click mode only | [settings S25](../docs/legacy/xxplorer/settings-backlog.md#p2--a-complete-pane) |
| S32 | Finish the sidebar's options. | Usage bars, empty drives and system mounts each have a switch that applies live. | P2 | — | partial: sections hide from their menus, and ZFS datasets, cloud and the Mac's Locations have switches. These three are left | [settings S32](../docs/legacy/xxplorer/settings-backlog.md#p2--a-complete-pane) |
| S33 | Choose full, compact or no status bar. | With it hidden, the selection size is still shown somewhere. | P2 | — | open | [settings S33](../docs/legacy/xxplorer/settings-backlog.md#p2--a-complete-pane) |
| S28 | Turn thumbnails off for one folder. | The choice is remembered like the view mode. Includes S26's leftover `kind_badge`. | P3 | — | open | [settings S28](../docs/legacy/xxplorer/settings-backlog.md#p3--after-10) |
| S31 | Offer compact and comfortable spacing. | Rows, padding and the sidebar follow one setting, with screenshots in all three themes. | P3 | — | open | [settings S31](../docs/legacy/xxplorer/settings-backlog.md#p3--after-10) |
| V21 | Offer presets for pictures, music and videos. | A folder type applies columns, sort and view; new folders that are mostly one kind get the match, if S16 allows. | P3 | — | open | [backlog v2 V21](../docs/legacy/xxplorer/backlogv2.md#p3--after-10) |
| B24 | Show git status on files. | It runs off the UI thread, and only inside repositories. | P3 | — | open | [polish B24](../docs/legacy/xxplorer/polish-backlog.md#p3--later) |
| V19 | Show Nextcloud and ownCloud state on Linux. | States come from the clients' socket; their menu items appear; nothing shows when no client runs. | P3 | — | partial: the Mac shows cloud status (MAC-C2). Linux has none | [backlog v2 V19](../docs/legacy/xxplorer/backlogv2.md#p3--after-10) |
| B26 | Animate zoom, view switches and the sidebar. | Transitions use mkit's motion tokens and respect reduced motion. | P3 | — | open: only Disk Usage's zoom moves | [polish B26](../docs/legacy/xxplorer/polish-backlog.md#p3--later) |

### Preview, metadata and permissions

Aim: see and correct what is in a file without opening another app.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| V6 | Do more in Quick Look. | Several items show as a grid; fullscreen has a slideshow; images rotate losslessly with undo; "Open with" is in the title bar; audio and video play through GStreamer. | P2 | — | partial: the Mac rotates pictures and plays media (MAC-S11, MAC-Q2). Linux has none of it, and no platform has the grid or slideshow | [backlog v2 V6](../docs/legacy/xxplorer/backlogv2.md#p2--what-makes-it-feel-finished) |
| PLAN-M5 | Finish the preview pane on Linux. | Photos show camera and date taken, and Markdown shows tables and images. | — | — | partial: the Mac shows the photo details. The Markdown part is open everywhere | [plan M5, "Left for later"](plan.md#m5--thumbnails-and-preview-2-weeks) |
| V10 | Edit media tags and photo dates in place. | Title, artist, album, track, year and date taken can be edited across a selection, as undoable jobs with fault tests. | P2 | — | open: `xx-meta` only reads | [backlog v2 V10](../docs/legacy/xxplorer/backlogv2.md#p2--what-makes-it-feel-finished) |
| PLAN-NOTE | Edit comments and ratings. | — | — | — | partial: search reads `user.xdg.comment`, and the Mac edits Finder comments (MAC-S3). Linux can't edit either | [plan §6.9](plan.md#69-tags-and-metadata), [M8](plan.md#m8--10-polish-and-later-items) |
| V20 | Edit access control lists. | Named users and groups, the mask and folder defaults can be edited as an undoable job; file systems without them say so. | P3 | — | partial: the Mac does (MAC-S4). On Linux the permissions doctor only reads them | [backlog v2 V20](../docs/legacy/xxplorer/backlogv2.md#p3--after-10) |
| S19 | Choose what the preview pane shows. | Its rows and media playback follow settings, and it reopens at its last width. | P2 | — | open | [settings S19](../docs/legacy/xxplorer/settings-backlog.md#p2--a-complete-pane) |
| S27 | Show and clear the thumbnail cache. | The size is worked out in the background, and clearing touches only the freedesktop folders. | P2 | — | open | [settings S27](../docs/legacy/xxplorer/settings-backlog.md#p2--a-complete-pane) |

### Search, places and recents

Aim: find by what a file is, not only by its name.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| V12 | Turn search terms into chips. | Each term becomes a chip with completions while typing; an unknown term is searched as text. | P2 | — | partial: the query language and saved searches shipped, and the Mac has Kind, Tag and Date menus (MAC-X2). Chips, completions and `in:` are left | [backlog v2 V12](../docs/legacy/xxplorer/backlogv2.md#p2--what-makes-it-feel-finished) |
| V13 | Ship "Search for" places. | A hideable sidebar group has Documents, Images, Audio, Videos and Modified today, as ordinary saved searches. | P2 | — | open | [backlog v2 V13](../docs/legacy/xxplorer/backlogv2.md#p2--what-makes-it-feel-finished) |
| S35 | Set search defaults. | Scope, content, hidden files, archives and excluded names each have a default, shown in the search bar's menu. | P2 | — | partial: the index choice exists | [settings S35](../docs/legacy/xxplorer/settings-backlog.md#p2--a-complete-pane) |
| S36 | Control what is remembered. | Recording can be turned off completely; clearing removes only xxplorer's own entries from the shared file. | P2 | — | open | [settings S36](../docs/legacy/xxplorer/settings-backlog.md#p2--a-complete-pane) |
| V18 | Merge several folders into a library. | A named list of folders browses as one view with a Location column and a default save folder. | P3 | — | open | [backlog v2 V18](../docs/legacy/xxplorer/backlogv2.md#p3--after-10) |
| B25 | Support Plasma Activities. | Items can be linked to an activity, and recents can follow it. | P3 | — | open | [polish B25](../docs/legacy/xxplorer/polish-backlog.md#p3--later) |

### Settings pane

Aim: as complete as Dolphin's and Explorer's, and easy to search. The setting for each feature is listed with that feature.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| S29 | Search the settings. | Typing filters rows by label, description and keyword; each section shows its matches; Enter jumps to the first. | P2 | — | partial: the section list it needs shipped (2026-12-14). The search is left | [settings S29](../docs/legacy/xxplorer/settings-backlog.md#p2--a-complete-pane) · Do it before the P2 rows fill the pane. |
| S30 | Choose fonts. | Interface and monospace families can be picked and apply live. | P2 | — | open | [settings S30](../docs/legacy/xxplorer/settings-backlog.md#p2--a-complete-pane) |
| S38 | Make xxplorer the default from Settings. | The row shows the current default, warns that other apps are affected, and is never run by tests on the owner's session. | P2 | — | open | [settings S38](../docs/legacy/xxplorer/settings-backlog.md#p2--a-complete-pane) · Needs a decision in the plan first. `install-local.sh --default` does it today. |
| S39 | Import Dolphin's settings. | One button maps `dolphinrc`, `kservicemenurc` and `ktrashrc`, then says what changed and what had no match. | P2 | — | open | [settings S39](../docs/legacy/xxplorer/settings-backlog.md#p2--a-complete-pane) |
| S40 | Reset settings, and open the file. | One section or everything can be reset; a backup is kept, and so are unknown keys and comments. | P3 | — | open | [settings S40](../docs/legacy/xxplorer/settings-backlog.md#p3--after-10) |
| S41 | Save a diagnostics report. | It has the version, theme, redacted settings and recent warnings, and no path beyond `~`. | P3 | — | open: needs XXPLORER-N3 for the warnings | [settings S41](../docs/legacy/xxplorer/settings-backlog.md#p3--after-10) |

### Accessibility, safety and the toolkit

Aim: usable without a mouse or a screen, and safe with untrusted files.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| V17, PLAN-R5 | Work with Orca. | Orca reads the view, sidebar, path bar, dialogs and job cards; an e2e check reads the tree over AT-SPI. | P2 | — | partial: GPUI does export a tree, and Details reached AT-SPI on KWin ([spike](spikes/m2-a11y/RESULTS.md)). The V17 text that nothing reaches it is out of date. Orca was never tried, and there is no e2e check | [backlog v2 V17](../docs/legacy/xxplorer/backlogv2.md#p2--what-makes-it-feel-finished), [plan §8.4](plan.md#84-accessibility) |
| PLAN-CONTRAST | Audit the light and high-contrast themes. | — | — | — | open | [plan M8](plan.md#m8--10-polish-and-later-items) |
| XXPLORER-N3 | Write the log file and crash report that the plan promises. | A panic leaves a backtrace in `~/.local/state/xxplorer/logs/`, and warnings go to a rotating file there. | — | — | new | [plan §8.3](plan.md#83-robustness-and-security) · `crates/xxplorer/src/main.rs` logs to stderr only, and no crate sets a panic hook. A panic inside a job is caught. MAC-P9 and WIN-K04 ask for the same on their platforms. |
| PLAN-R8 | Put the thumbnail helper behind seccomp. | — | — | — | open: it has resource limits and a timeout | [plan R8](plan.md#10-risks-and-open-questions) |
| PLAN-R3 | Send local mkit changes upstream. | Submenus that open on hover, and `text_keys.rs`, are in mkit, and the pin includes them. A form keeps its element id between frames and wraps its helper text, and a button's tooltip hides when its menu opens. | — | — | partial: mkit #3 to #10 landed (WIN-003). The first two are still local, and neither of the last two was found in the pinned mkit | [plan R3](plan.md#10-risks-and-open-questions), [polish, follow-ups to B2 and B27](../docs/legacy/xxplorer/polish-backlog.md#p1--daily-friction), [decision log, 2026-12-14](plan.md#11-decision-log) |

### Network shares

Aim: servers open like folders, keep working after sleep, and never lose a write.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| N16 | Mount shares through the kernel with a small polkit helper. | Only listed file systems, options and paths under `/run/media/$USER/net` are accepted; N5's safety tests pass on both kernel clients before writes are allowed. | P1 for NFS, P2 for SMB | — | open | [share N16](../docs/legacy/xxplorer/share-backlog.md#p2--finished) · The only way to write to NFS: GVfs's client can't be trusted with writes (N6). |
| XXPLORER-N4 | Clean up mounts that a killed xxplorer left behind. | At launch, dead SFTP and `xs://` mounts of an earlier run are unmounted, and live ones are left alone. | — | — | new | [decision log, 2026-12-15](plan.md#11-decision-log): "A killed xxplorer leaves its FUSE mounts behind (as SFTP does: no `auto_unmount`)." No clean-up was found in `crates/xx-sys/src/network`. MAC-N5 needs the same. |
| XXPLORER-N5 | Finish `xs://` folders. | Rename, move, delete, new folder and links work on an `xs://` folder, and `xs://` to `xs://` copies run. | — | — | new | [decision log, 2026-12-15](plan.md#11-decision-log): read-only mounts and copies shipped; these were "left for later". The engine's side is [FEAT-F14 in the xs backlog](../xs/backlog.md). Linux only until MAC-N5. |
| N9 | See a share reconnect after a real suspend. | Shares come back by themselves after sleep. | P1 | — | partial: built and tested with a paused server. No real suspend was seen | [share N9](../docs/legacy/xxplorer/share-backlog.md#p1--the-core-flow) |
| N11 | Sign in with Kerberos. | With a valid ticket, SMB and NFS mount without a prompt; without one, the password sheet appears. Tested with a loopback KDC. | P2 | — | open | [share N11](../docs/legacy/xxplorer/share-backlog.md#p2--finished) |
| N12 | Show a share's details in Properties. | Address, protocol version, user, backend, capacity and free space, with a button that copies the address without the password. | P2 | — | open | [share N12](../docs/legacy/xxplorer/share-backlog.md#p2--finished) |
| N13, B23 | Browse the network. | Servers found through Avahi and WS-Discovery appear live; opening one lists its shares; a slow host never blocks. | P2 | — | open: the Mac's version is MAC-N2 | [share N13](../docs/legacy/xxplorer/share-backlog.md#p2--finished), [polish B23](../docs/legacy/xxplorer/polish-backlog.md#p3--later) |
| N14 | Show who a server is connected as. | A header on a share's root has Connect As… and Disconnect. | P2 | — | open | [share N14](../docs/legacy/xxplorer/share-backlog.md#p2--finished) |
| N15 | Reconnect at login and on demand. | Chosen servers mount in the background with one notice for failures; a saved path under an unmounted share mounts it first. | P2 | — | open: the Mac's version is MAC-N7 | [share N15](../docs/legacy/xxplorer/share-backlog.md#p2--finished) |
| N17 | Set advanced options per server. | Read-only, protocol versions, encryption, and soft or hard mounts are saved, after checking that Dolphin keeps them. | P3 | — | open | [share N17](../docs/legacy/xxplorer/share-backlog.md#p3--later) |
| N18 | Cancel thumbnail reads when a share drops. | Reads stop with the share, and the old "Today" line in S26 is corrected. | P3 | — | partial: the switches for shares and the size limit exist and are used. The cancelling is left | [share N18](../docs/legacy/xxplorer/share-backlog.md#p3--later) |
| N19 | Scan a share carefully in Disk Usage. | It warns first, uses fewer threads, and finds the saved scan again after a remount. | P3 | — | open | [share N19](../docs/legacy/xxplorer/share-backlog.md#p3--later) |

### Drives and the Disk Imager

Aim: drives and disk images can be opened, made and written safely.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| IMG-I2 | Open and release USB drives for writing, through udisks2. | `open_device`, unmount-all with busy reporting, `rescan`, `power_off` and `--list-targets` exist; a loop-device e2e writes and verifies. | — | 3–4 days | partial: the Mac side is built (MAC-D6). The Linux side isn't | [imager I2](plan-imager.md#i2--udisks2-plumbing-34-days) |
| IMG-I3 | Build the Flash view. | The view, its confirmation, progress and result, Flash to ▸, My Computer's cards and the `[imager]` settings work; `scripts/e2e/imager.sh` passes; the owner writes one real ISO. | — | 1–1.5 weeks | open: the boards are drawn and agreed. Every platform waits for it | [imager I3](plan-imager.md#i3--the-flash-view-and-integration-115-weeks) |
| IMG-I4 | Ship `xximg` as an app of its own. | Open with ▸ Disk Imager on an ISO opens it with the image set. | — | 2–3 days | open | [imager I4](plan-imager.md#i4--xximg-23-days) |
| IMG-I5 | Add later imager features. | Make an image from a drive, check signed checksums, and write several drives at once. | — | — | open: formatting a stick back, also on the list, shipped as Format… | [imager I5](plan-imager.md#i5--later) · A Windows installer path only if a safe design exists. |
| V9 | Mount ISO and IMG files on Linux. | Mount sets up a read-only loop device through udisks2; it appears under Devices; Eject removes it. | P2 | — | partial: the Mac opens disk images (MAC-D2) | [backlog v2 V9](../docs/legacy/xxplorer/backlogv2.md#p2--what-makes-it-feel-finished) |
| V23 | Ask what to do with a new drive. | Opt-in; Open, Import photos or Nothing, remembered per drive; silent when Plasma's notifier handled it. | P3 | — | open: the Mac's version is MAC-E8 | [backlog v2 V23](../docs/legacy/xxplorer/backlogv2.md#p3--after-10) |

### Disk Usage

Aim: the map and `xxdu` are complete for daily use. Milestones D0 to D5 shipped; these are their leftovers.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| S46 | Follow the Trash confirmation from the map. | With "Moving to the Trash" on, Trash from Disk Usage asks too. | — | — | partial: the setting exists, and the Mac asks for locked and cloud items. `diskusage/actions.rs` never reads the setting | [settings S46](../docs/legacy/xxplorer/settings-backlog.md#disk-usage-plan-ncdumd-10) |
| DU-JOBS | Run trash and delete from the map as job cards. | They show progress, and Plasma is told, as for other jobs. | — | — | open | [Disk Usage D4, "not done"](plan-ncdu.md#d4--actions-and-settings-1-week--done-2026-12-02) |
| DU-NOTRASH | Don't offer Move to Trash where there is none. | On such a disk the menu says so or offers Delete. | — | — | partial: done on the Mac. On Linux it fails with a message | [Disk Usage D4](plan-ncdu.md#d4--actions-and-settings-1-week--done-2026-12-02) |
| DU-WATCH | Mark the map stale when its folder changes. | A change in the folder on show offers a rescan. | — | — | open | [Disk Usage §3.6](plan-ncdu.md#36-staying-current) |
| DU-KEYS | Reach everything by keyboard. | The legend takes the keyboard, arrows move between tiles, and the list has ncdu's keys `s n C M d r e i g`. | — | — | partial: the list has arrows, `j k h l`, Enter, `a`, Delete and F5 | [Disk Usage §6.1](plan-ncdu.md#61-tree-list-ncdu), [D3](plan-ncdu.md#d3--treemap-polish-colour-cushions-and-the-legend-1-week--done-2026-12-02) |
| DU-LINKS | Open Disk Usage from Properties and from the low-space notice. | Both lead to a scan of that folder or disk. | — | — | open | [Disk Usage §9.1](plan-ncdu.md#91-as-a-view-in-xxplorer) |
| DU-SESSION | Restore Disk Usage tabs with the session. | — | — | — | open | [Disk Usage §9.1](plan-ncdu.md#91-as-a-view-in-xxplorer) |
| DU-ANIM | Finish the map's animation. | Scan updates cross-fade in 120 ms, and zooming out animates. | — | — | partial: zooming in animates. GPUI's image painting has no opacity | [Disk Usage §5.6](plan-ncdu.md#56-live-updates-and-animation) |
| DU-LIMITS | Cover the scanner's two untested limits. | Folders deeper than `PATH_MAX` are scanned, and cold-cache times on NVMe are recorded. | — | — | open: the cold run needs root | [Disk Usage D1](plan-ncdu.md#d1--xx-du-core-1-week--done-2026-12-01), [§11](plan-ncdu.md#11-performance-budgets) |
| DU-ROOT | Scan as administrator. | — | — | — | open: waits for PLAN-ADMIN | [Disk Usage question 5](plan-ncdu.md#14-open-questions) |

### Archives and Extract

Aim: every common archive opens, safely. E0 to E4 shipped, and E5 except its last checks. The `xc` library has [its own backlog](../xc/backlog.md); xxplorer uses libarchive through `xx-archive`, not `xc`.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| EXT-E5 | Finish the checks on real archives. | The E5 steps pass on the owner's KWin session; a multi-GB RAR5 and compressed and solid RAR files extract. | — | — | partial: passed on a headless desktop and with a 620 MB 7z. There is no large RAR5 on the drives, and no compressed RAR fixture | [extract E5, "Not done"](plan-extract.md#e5--fallbacks-settings-polish-34-days--done-2026-12-01-except-the-kwin-run) |
| EXT-MERGE | Extract into a folder that already has files. | Extract To… merges, with an "Existing files" choice; `extract_here = "flat"` is accepted. | — | — | open: needs merge publishing in the job engine | [extract §5.3](plan-extract.md#53-conflicts), [§5.4](plan-extract.md#54-extract-to) |
| EXT-JOBS | Handle several extractions at once. | Clicking a job card opens its dialog again, and several dialogs can be open. | — | — | open | [extract §4.5](plan-extract.md#45-several-jobs) |
| EXT-ENC | Choose the filename encoding in the archive browser. | Names that aren't UTF-8 can be read before extracting. | — | — | partial: the Extract dialog has the choice. The browser doesn't | [extract §7.3](plan-extract.md#73-filename-encodings) |
| EXT-UI | Finish the small parts of the dialog and menu. | Menu items show where output goes in a tooltip, and console text can be selected. | — | — | partial: Copy log works. mkit's `MenuItem` has no tooltip | [extract §2.3](plan-extract.md#23-tooltips), [§4.2](plan-extract.md#42-the-console) |
| EXT-FMT | Read more formats on request. | `.dmg`, squashfs, AppImage, self-extracting `.exe` and newer `.zipx`, each through an outside tool. | — | — | open | [extract question 3](plan-extract.md#12-open-questions) |

### Convert

Aim: one video or a batch of pictures converts safely from the file manager. Nearly everything shipped on 2026-12-06; what is left is mostly proof.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| CV-1205, CV-1102 | Run Convert on the owner's desktop. | A VAAPI encode on the RX 9070, an HDR clip, 400 photos and the dialogs at 100 % and 150 % are logged in `docs/dogfood.md`; Pause, Continue and Cancel work from Plasma's own job view. | P0 | S | partial: cards and cancel pass on a private desktop | [convert CV-1205](../docs/legacy/xxplorer/backlog-convert.md#e12-safety-tests-and-e2e), [CV-1102](../docs/legacy/xxplorer/backlog-convert.md#e11-queue-and-jobs) |
| CV-1201 | Prove that hostile media can't hang the app. | A corpus with a truncated MP4, a HEIC bomb and a playlist that points at a URL ends every job in an error, with no network access. | P0 | S | partial: the 120 s stall limit, the time limit per image and the protocol allow-list are in the code. No such corpus was found in the tests | [convert CV-1201](../docs/legacy/xxplorer/backlog-convert.md#e12-safety-tests-and-e2e) |
| CV-1203 | Finish the video e2e script. | `convert-video.sh` also covers cancel and the refusal on a read-only share. | P1 | M | partial: preset and range pass, and cancel passes in `convert-inhibit.sh`. The read-only refusal isn't in either | [convert CV-1203](../docs/legacy/xxplorer/backlog-convert.md#e12-safety-tests-and-e2e), [spike](spikes/convert/RESULTS.md) |
| CV-804 | Check the size estimate for mixed batches. | Totals on the mixed corpus are within ±20 %. | P1 | S | partial: the estimator was rewritten after the first one missed by −55 % to +40 %. The new one was never measured | [convert CV-804](../docs/legacy/xxplorer/backlog-convert.md#e8-image-dialog-frame-sources-and-preview) |
| CV-1003 | Run the HandBrake import. | The fixture presets import and list the fields they skip, in the tests and the dialog. | P2 | M | partial: importer, fixture and tests exist. The spike says they were not run | [convert CV-1003](../docs/legacy/xxplorer/backlog-convert.md#e10-presets) |
| CV-605 | Look at a tone-mapped HDR clip. | An HLG clip converted to H.264 looks right on an SDR screen. | P1 | M | partial: the pixels and tags are tested. The owner hasn't looked | [convert CV-605](../docs/legacy/xxplorer/backlog-convert.md#e6-dimensions-and-filters-tabs) |
| CV-403 | Give VAAPI an effort setting. | Each stop changes the result on the tested devices, or the choice stays hidden. | P0 | S | partial: the other encoders have the slider. The RX 9070 gave identical files at five levels, so it is not offered | [convert CV-403](../docs/legacy/xxplorer/backlog-convert.md#e4-video-tab-encoder-and-quality), [spike](spikes/convert/RESULTS.md) |
| CV-002 | Complete the spike's corpus. | The size error is recorded on real clips and 20 camera photos. | P0 | M | partial: measured on generated files only | [convert CV-002](../docs/legacy/xxplorer/backlog-convert.md#e0-governance-design-and-spike), [spike](spikes/convert/RESULTS.md) |
| CV-301 | Ask before closing with unsaved preset edits. | Esc asks first. | P0 | M | partial: the dialog shipped. No such question was found in the code | [convert CV-301](../docs/legacy/xxplorer/backlog-convert.md#e3-video-dialog-frame-source-and-range) |

### Packaging and releases for Linux

Aim: someone else can install it.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| PLAN-PKG | Package for Arch and the AUR. | `xxplorer` and `xxplorer-git` install the apps, the helper and the desktop files. | — | — | open | [plan M8](plan.md#m8--10-polish-and-later-items) |
| PLAN-META | Add AppStream metadata. | — | — | — | open | [plan M8](plan.md#m8--10-polish-and-later-items) |
| PLAN-MAN | Write the man page for `xxplorer`. | — | — | — | partial: `xxdu` has one ([docs/man/xxdu.1](docs/man/xxdu.1)) | [plan M8](plan.md#m8--10-polish-and-later-items) |
| PLAN-REL | Set up a release process. | — | — | — | open: the old repository tagged a 0.2.0 that this tree doesn't have (XXPLORER-N6) | [plan M8](plan.md#m8--10-polish-and-later-items) |

### Phones from Linux

Aim: an iPhone in the sidebar, as close to Finder as Linux allows, and Android beside it. Nothing is built. The Mac's own iPhone work is MAC-H6, MAC-E5 and MAC-E7.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| PH0 | Try the three ways to talk to an iPhone. | `spikes/phone/RESULTS.md` records trust, storage, photo layout, app files, speed, lock and cancel, and picks a stack for files and one for device services. | P0 | — | open: needs the owner's iPhone | [phones PH0](../docs/legacy/xxplorer/phone-backlog.md#p0--decide-before-building) |
| PH1 | Show a plugged-in iPhone. | Its row appears within 2 s and goes when unplugged; a tab inside says it was disconnected. | P1 | — | open | [phones PH1](../docs/legacy/xxplorer/phone-backlog.md#p1--the-core) |
| PH2 | Explain trust and lock states. | Locked, waiting, refused and trusted each say what to do, from recorded errors and on the real phone. | P1 | — | open | [phones PH2](../docs/legacy/xxplorer/phone-backlog.md#p1--the-core) |
| PH3 | Browse the phone's photos. | 5,000 items list within the plan's budget, HEIC thumbnails show, and copies out are verified. | P1 | — | open | [phones PH3](../docs/legacy/xxplorer/phone-backlog.md#p1--the-core) |
| PH4 | Import photos. | A second import copies nothing; 3 new photos import as 3; the ledger survives a crash; Live Photos stay together. | P1 | — | open | [phones PH4](../docs/legacy/xxplorer/phone-backlog.md#p1--the-core) |
| PH5 | Open the documents of apps that share them. | Files go both ways, and deleting asks first. | P1 | — | open | [phones PH5](../docs/legacy/xxplorer/phone-backlog.md#p1--the-core) |
| PH6 | Send files to an app on the phone. | Send to ▸ the phone ▸ an app lands in its documents through a verified job. | P1 | — | open | [phones PH6](../docs/legacy/xxplorer/phone-backlog.md#p1--the-core) |
| PH7 | Reach the phone over Wi-Fi. | It appears within 10 s of joining the network and imports; if that needs root, the reason is recorded. | P2 | — | open | [phones PH7](../docs/legacy/xxplorer/phone-backlog.md#p2--finished) |
| PH8 | Back up the phone. | A full encrypted backup completes and is listed; an interrupted one resumes or is discarded cleanly. | P2 | — | open | [phones PH8](../docs/legacy/xxplorer/phone-backlog.md#p2--finished) |
| PH9 | Give the phone a page. | Name, model, storage and battery are read off the UI thread; renaming works; a locked phone shows what it may. | P2 | — | open | [phones PH9](../docs/legacy/xxplorer/phone-backlog.md#p2--finished) |
| PH10 | Show KDE Connect devices. | An Android phone browses and receives files; an iPhone with the app open receives one. | P2 | — | partial: Send to ▸ KDE Connect shipped. Rows and browsing are left | [phones PH10](../docs/legacy/xxplorer/phone-backlog.md#p2--finished) |
| PH11 | Send and receive with a QR code, with no app. | A file goes each way; the server binds to the LAN only and stops on time. | P2 | — | open | [phones PH11](../docs/legacy/xxplorer/phone-backlog.md#p2--finished) |
| PH12 | Browse Android phones over MTP. | One in file-transfer mode browses and imports like an iPhone. | P2 | — | open | [phones PH12](../docs/legacy/xxplorer/phone-backlog.md#p2--finished) |
| PH13 | Delete photos from the phone after import. | A spike shows a safe way, or the item closes as not safely possible. | P3 | — | open | [phones PH13](../docs/legacy/xxplorer/phone-backlog.md#p3--later) |
| PH14 | Restore a backup, and browse one. | A restore to the same phone succeeds, and an encrypted backup browses read-only. | P3 | — | open | [phones PH14](../docs/legacy/xxplorer/phone-backlog.md#p3--later) |
| PH15 | Point to an app for notifications and calls. | The phone's page links to one if a good one appears. xxplorer does not do it itself. | P3 | — | open | [phones PH15](../docs/legacy/xxplorer/phone-backlog.md#p3--later) |
| PH16 | Mount iCloud Drive through rclone. | Connect to Server offers it with the sign-in steps and the caveats, marked experimental. | P3 | — | open | [phones PH16](../docs/legacy/xxplorer/phone-backlog.md#p3--later) |

### macOS: tests, signing and app folders

Aim: fixes are checked as they land, and permissions survive a rebuild. These P0s come first. Most Mac features were built on 13 to 15 December over ssh, so many rows below say `partial` only because nobody has looked at them on the Mac's own screen. Sources: the [Mac order of work](../docs/legacy/xxplorer/backlog-mac.md#4-order-of-work) and its [checks on a real Mac](../docs/legacy/xxplorer/backlog-mac.md#6-checks-on-a-real-mac).

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| MAC-T1 | Build and test xxplorer on a Mac in CI. | Format, clippy, tests and the bundle run on Apple silicon, and a change that breaks them fails its pull request. | P0 | S | open: `.github/workflows/ci.yml` has one Mac job, for `xt` | [Mac T1](../docs/legacy/xxplorer/backlog-mac.md#t--tests-ci-and-speed) |
| MAC-T2 | Compare copied metadata with Finder's in CI. | One fixture with every kind of metadata is checked on APFS, case-sensitive APFS, exFAT and HFS+ images. | P0 | M | partial: `xx-ops/src/native/tests.rs` covers APFS and exFAT. It isn't in CI | [Mac T2](../docs/legacy/xxplorer/backlog-mac.md#t--tests-ci-and-speed) |
| MAC-P1 | Sign development builds with one identity. | Permissions granted once survive a rebuild. | P0 | S | open: `bundle-macos.sh` signs ad hoc | [Mac P1](../docs/legacy/xxplorer/backlog-mac.md#p--permissions-packaging-and-updates) |
| MAC-P6 | Keep files in xxplorer's own folders. | Nothing is written outside `Application Support/xxplorer`, `Caches/xxplorer` and `Logs/xxplorer`; old files move once. | P1 | S | partial: thumbnails moved, and the Trash is the system's. `user-places.xbel` is still in `Application Support` (`xx-desktop/src/places.rs:108`) | [Mac P6](../docs/legacy/xxplorer/backlog-mac.md#p--permissions-packaging-and-updates) |
| MAC-P7 | Replace the installed app with one command. | The old app is kept until the new one starts. | P1 | S | done (16 December): `scripts/install-macos.sh` builds (or takes `--from` a bundle), copies the app in beside the old one, checks its signature and that it starts (`--version`), swaps them, and moves the old one to the Trash; on failure the old one stays. `bundle-macos.sh` replaces its own earlier output. Used to install this build | [Mac P7](../docs/legacy/xxplorer/backlog-mac.md#p--permissions-packaging-and-updates) |
| MAC-T3 | Run end-to-end checks on a Mac. | Open, navigate, create, copy, paste, trash, undo, tag and relaunch run from one command. | P1 | M | open | [Mac T3](../docs/legacy/xxplorer/backlog-mac.md#t--tests-ci-and-speed) |
| MAC-T4 | Take screenshots of every view. | One command makes the set in light and dark. | P1 | S | open | [Mac T4](../docs/legacy/xxplorer/backlog-mac.md#t--tests-ci-and-speed) |
| MAC-T5 | Set speed budgets for Apple silicon. | Launch, 100,000 items, 120 Hz scrolling, memory and idle energy are in the plan's §8.1. | P1 | M | open | [Mac T5](../docs/legacy/xxplorer/backlog-mac.md#t--tests-ci-and-speed) |
| MAC-T6 | Test FSEvents under load. | After 50,000 changes the listing matches the disk. | P1 | S | open | [Mac T6](../docs/legacy/xxplorer/backlog-mac.md#t--tests-ci-and-speed) |
| MAC-T7 | Test the oldest and newest macOS. | Both run before a release. | P2 | S | open | [Mac T7](../docs/legacy/xxplorer/backlog-mac.md#t--tests-ci-and-speed) |

### macOS: permissions and distribution

Aim: a notarised app that explains what it asks for.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| MAC-P2 | Explain Full Disk Access. | A first-run page says what works without it; a refused folder shows "Allow access…", not an empty list. | P1 | M | done (16 December, not seen on screen): a folder macOS's privacy protection refuses (EPERM, not EACCES) shows "Allow access…", opening Full Disk Access or, for Desktop, Documents, Downloads, drives, servers and cloud folders, Files and Folders; it is tried every 2 s and opens once allowed. The first-run card says what works without Full Disk Access and notices when it is turned on | [Mac P2](../docs/legacy/xxplorer/backlog-mac.md#p--permissions-packaging-and-updates) |
| MAC-P3 | Say why each permission is asked for. | Desktop, Documents, Downloads, removable and network volumes have a text, and the prompt comes only when the folder is opened. | P1 | S | done (16 December, prompts not seen): the Info.plist explains Desktop, Documents, Downloads, removable and network volumes, the local network, cloud folders and Apple events. Read through the code: at startup the sidebar only checks those folders exist, which asks nothing; their contents are read when they are opened | [Mac P3](../docs/legacy/xxplorer/backlog-mac.md#p--permissions-packaging-and-updates) |
| MAC-P4 | Notarise the app and make a DMG. | A downloaded DMG opens on a clean Mac with no warning; helpers and libraries are signed too. | P1 | M | open: needs a Developer ID | [Mac P4](../docs/legacy/xxplorer/backlog-mac.md#p--permissions-packaging-and-updates) |
| MAC-P5 | Offer administrator rights. | A helper with a short fixed list checks its caller and logs every operation. | P2 | L | open | [Mac P5](../docs/legacy/xxplorer/backlog-mac.md#p--permissions-packaging-and-updates) |
| MAC-P8 | Update the app. | A Homebrew cask and signed in-app updates keep settings, permissions and running jobs. | P2 | M | open | [Mac P8](../docs/legacy/xxplorer/backlog-mac.md#p--permissions-packaging-and-updates) |
| MAC-P9 | Keep crash reports locally. | A forced crash leaves a readable report in `Logs/xxplorer`. | P2 | S | open: see XXPLORER-N3 | [Mac P9](../docs/legacy/xxplorer/backlog-mac.md#p--permissions-packaging-and-updates) |

### macOS: system integration

Aim: notifications, Dock, sleep and quitting behave as in any Mac app.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| MAC-H2 | Notify when jobs finish or fail. | Notices have Show and Undo, appear only when xxplorer is behind, and follow Focus. | P1 | S | done (built 16 December, not yet seen on screen): job and conversion notices go through the notification centre, only while no xxplorer window is in front, with Show and, for a job that can be undone, Undo. A test build is not an app, so it gets none; the first notice asks permission | [Mac H2](../docs/legacy/xxplorer/backlog-mac.md#h--system-integration) |
| MAC-H5 | Quit safely. | Quitting or logging out during a copy asks first; a forced quit resumes from the journal. | P1 | S | done (built 16 December): ⌘Q, Quit in the Dock, log out and restart ask while a job runs (`applicationShouldTerminate:`); paused jobs don't count. The journal resumes the rest. Not yet tried by logging out | [Mac H5](../docs/legacy/xxplorer/backlog-mac.md#h--system-integration) |
| MAC-H4 | Stay awake during jobs. | `pmset -g assertions` lists xxplorer during a job and not after. | P1 | S | done: a running job holds an activity that keeps the Mac from idle sleep and out of App Nap; checked with `pmset -g assertions` | [Mac H4](../docs/legacy/xxplorer/backlog-mac.md#h--system-integration) |
| MAC-H3 | Show progress in the Dock and on files. | A long copy shows on the icon, and another app's download shows in xxplorer. | P1 | S | done (built 16 December): the Dock icon shows the jobs' progress, with a count when there are several; copies and moves report progress on the items they write, and rows show a bar while another app reports progress on an item (checked across two processes; the Dock drawing not yet seen) | [Mac H3](../docs/legacy/xxplorer/backlog-mac.md#h--system-integration) |
| MAC-H1 | Be the default file browser. | "Show in Finder" in a browser selects the file in xxplorer, and turning it off restores Finder. | P1 | M | open: the spike means setting `NSFileViewer` for the whole account, which changes the default app; it needs the owner's OK or a test account | [Mac H1](../docs/legacy/xxplorer/backlog-mac.md#h--system-integration) |
| MAC-H7 | Add "Open in xxplorer" to Finder. | It works from the installed app and can be turned off. | P2 | M | partial: "Open in xxplorer" is a system Service in Finder's right-click menu, which System Settings can turn off. Left: a toolbar button, which needs a Finder Sync extension | [Mac H7](../docs/legacy/xxplorer/backlog-mac.md#h--system-integration) |
| MAC-H8 | Point another app's open panel at this folder. | Off by default, works in three common apps. | P2 | M | open | [Mac H8](../docs/legacy/xxplorer/backlog-mac.md#h--system-integration) |
| MAC-H9 | Install the command-line tools. | `xxplorer PATH` in Terminal uses the running app. | P2 | S | done (built 16 December): xxplorer ▸ Install Command-Line Tools… writes `xxplorer` and `xxdu` scripts into /usr/local/bin, /opt/homebrew/bin or ~/.local/bin; `xxplorer PATH` goes through `open`, so it reaches the running app. Only its own marked scripts are replaced or removed | [Mac H9](../docs/legacy/xxplorer/backlog-mac.md#h--system-integration) |
| MAC-H10 | Add widgets or a menu bar item. | Off by default. | P3 | M | open | [Mac H10](../docs/legacy/xxplorer/backlog-mac.md#h--system-integration) |

### macOS: network

Aim: servers connect and reconnect as they do in Finder.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| MAC-N5 | Open SFTP servers as folders. | A server works in other apps too, with no kernel extension, and "Connect via SFTP…" is back in the menus. | P2 | L | partial: built on 15 December. SFTP mounts through a loopback NFS server (spike D7) and "Connect via SFTP…" is back in the menus; the sidebar lists the mount by its server's name, and a mount left by a crashed run is swept at the next connect. Checked against freya from the Mac (connect, mount, sidebar, disconnect) and against OpenSSH's sftp-server on both systems; reading files through the mount needs the app's network-volume permission, so no run in the app is recorded yet. Left: that run, throughput, unmounting on quit, and `xs://` | [Mac N5](../docs/legacy/xxplorer/backlog-mac.md#n--network), [spike](spikes/mac-remote-fs/RESULTS.md) |
| MAC-N1 | Test SMB and NFS against real servers. | The share backlog's checks pass from the Mac against the NAS, and a dead server never freezes the window. | P1 | M | done 2026-12-15: `xx-sys/tests/shares_mac.rs` (ignored; run against freya). SMB: share list (`smbutil`), guest mount, drop and reconnect pass. NFS: exports listed; freya's `secure` exports refuse the Mac (Finder too), and xxplorer says so within 50 ms (it asks MOUNT first) and to add `insecure`. A slow connect can be cancelled from the status bar. Dead server (paused Samba): the volume list and the window's questions stay within their deadlines. Guest refusals seen across ssh runs: MAC-N8. Plan §11 | [Mac N1](../docs/legacy/xxplorer/backlog-mac.md#n--network) |
| MAC-N8 | Guest shares mount again right after an eject. | Find why NetFS refused guest remounts during MAC-N1's runs. | P2 | S | done 2026-12-15: not a bug. macOS refuses guest mounts of a server for some minutes after a *different login session* mounted one of its shares as a guest; each ssh command is its own session, and the app always runs in the one desktop session. Same session, separate processes: no refusal. `tests/shares_mac.rs` says to run from one ssh command. | Plan §11 |
| MAC-N3 | Handle wake and network changes. | After sleep, shares reconnect or show as offline within seconds. | P1 | S | partial: built on 15 December. `wake.rs` hears the Mac wake (`NSWorkspaceDidWakeNotification`) and an IPv4 address arriving on an `en` interface (routing socket), so panes on a share check it and reload, and a dropped SMB or NFS share mounts again from its mount-table address without a dialog (Keychain or guest). Checked by posting the wake notification in a test and by stopping an SFTP server under a mounted folder (calls fail at once). Not checked: a real sleep and a real network change on the Mac | [Mac N3](../docs/legacy/xxplorer/backlog-mac.md#n--network) |
| MAC-N2 | Show nearby Macs and NAS boxes. | What Finder shows appears within five seconds. | P1 | M | done on 15 December: computers that share files over SMB, found through Bonjour (`xx_sys::nearby`, `dns_sd`), are listed under Network with a laptop, Mac or server icon from their `_device-info` model; a click connects as Connect to Server does. FREYA appeared in 19 ms from the Mac. AFP-only machines and Share Screen wait for MAC-N6; Linux browsing is still N13 | [Mac N2](../docs/legacy/xxplorer/backlog-mac.md#n--network) |
| MAC-N4 | Keep passwords in the Keychain. | Nothing is stored in a file; deleting the entry asks again. | P1 | S | done on 15 December for SMB: xxplorer's own sign-in sheet replaces the system dialog (which stays only for the bare-server share picker); a saved password is used without asking, and Remember saves to the login Keychain as an internet password, as Finder does, only once it has worked. Checked against a disposable Samba with a login from the Mac, and with a file keychain. macOS reuses a recent SMB session for some minutes whatever password it is given, so a deleted entry asks again once that has passed | [Mac N4](../docs/legacy/xxplorer/backlog-mac.md#n--network) |
| MAC-N6 | Connect to WebDAV and AFP, and share screens. | `https://` and `afp://` connect; screen sharing opens the system's app or `xv`. | P2 | S | done on 15 December: `http://`, `https://` and `afp://` addresses mount through NetFS with the same sign-in as SMB (the sheet, the Keychain under each protocol, Remember); an AFP server without a volume opens the system picker. `vnc://` in Connect to Server, and Share Screen on a nearby Mac that offers it (Bonjour `_rfb._tcp`, resolved on click), open the Mac's Screen Sharing. WebDAV checked from the Mac against a disposable Apache with Digest sign-in on its loopback, including the reconnect address. Not checked: AFP (no server here) and opening Screen Sharing (it would open a window on the Mac); `xv` instead of Screen Sharing is not done (xv is not installed on the Mac) | [Mac N6](../docs/legacy/xxplorer/backlog-mac.md#n--network) |
| MAC-N7 | Reconnect chosen servers at login. | No window opens for each one. | P2 | S | done on 15 December: Connect at Login, ticked in the sidebar menu of a saved server or a mounted share (SMB, NFS, AFP, WebDAV; not SFTP), lists it in `login-servers`; a LaunchAgent in `~/Library/LaunchAgents` runs `xxplorer --connect-saved` at login, which mounts them with the Keychain's password and no window, tries again for a minute while the network comes up, and leaves what failed for the next window to say once. Checked on the Mac: the WebDAV test server connected from a file keychain, an unreachable server was reported, the real binary ran headless and exited, and `plutil` accepts the agent. Not checked: a real login (the agent was not installed for real) | [Mac N7](../docs/legacy/xxplorer/backlog-mac.md#n--network) |

### macOS: drives, images and Time Machine

Aim: every disk shows up, can be used, and is never erased by mistake. All of it was built without a real stick.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| MAC-E1 | Use external drives. | The checks pass with a stick, an SSD and an SD card. | P1 | M | partial: built, and tested with disk images. Covers MAC-D1 | [Mac E1](../docs/legacy/xxplorer/backlog-mac.md#e--external-drives-cameras-and-other-devices), [D1](../docs/legacy/xxplorer/backlog-mac.md#d--disks-images-and-time-machine) |
| MAC-E2 | Survive a drive that is pulled out. | A stick pulled during a copy in each direction and put back loses nothing after a retry. | P1 | S | partial 2026-12-15: done on disk images, not yet with a real stick. Copies already wrote into a hidden stage and named a file only once complete and synced. `tests/pulled_drive.rs` pulls an exFAT image (`hdiutil detach -force`) halfway through a copy in each direction: the copy stops, a retry with the drive still out fails and writes nothing where it was, and a retry once it is back leaves every file byte-identical with no stage left. The job card says "“NAME” was unplugged. Plug it back in, then Retry." | [Mac E2](../docs/legacy/xxplorer/backlog-mac.md#e--external-drives-cameras-and-other-devices) |
| MAC-E3 | Show what kind of drive it is. | Stick, SSD, SD card, disc, image and Time Machine disk are told apart, with the drive's own icon. | P1 | S | partial 2026-12-15: built; seen with disk images and, on Linux, a USB disk. Each volume has a kind (disk, external drive, USB stick, SD card, disc, disk image, Time Machine disk) from udisks2 or Disk Arbitration, with its own icon, a word in the hover text and on My Computer, and the drive's own `.VolumeIcon.icns` on a Mac. Same-named drives get a dim word (kind, else size, else disk). The MacBook's SD slot reports its cards as internal; they now count as external (no Eject before). Not tried: a real stick, SD card, disc or backup disk | [Mac E3](../docs/legacy/xxplorer/backlog-mac.md#e--external-drives-cameras-and-other-devices) |
| MAC-D3 | Finish the Locations section. | It matches Finder's. | P1 | S | partial: built, with switches. Not seen on the screen | [Mac D3](../docs/legacy/xxplorer/backlog-mac.md#d--disks-images-and-time-machine) |
| MAC-D2 | Open disk images. | A DMG mounts on double-click; passwords use the system's dialog. | P1 | S | partial: built. The system's password dialog could not be tried over ssh | [Mac D2](../docs/legacy/xxplorer/backlog-mac.md#d--disks-images-and-time-machine) |
| MAC-D5 | Format disks. | Each format works on a spare stick, whole drive and single volume; system, internal and Time Machine disks are refused. | P2 | L | partial: tested on disk images only | [Mac D5](../docs/legacy/xxplorer/backlog-mac.md#d--disks-images-and-time-machine) |
| MAC-D6 | Write images to USB sticks. | An ISO is written and verified on a stick, with the same refusals. | P2 | L | partial: the engine wrote and verified a disk image. `authopen` is untried, and there is no Flash view (IMG-I3) | [Mac D6](../docs/legacy/xxplorer/backlog-mac.md#d--disks-images-and-time-machine), [spike](spikes/mac-imager/RESULTS.md) |
| MAC-D7 | Make disk images from a folder. | The image opens in Finder. | P2 | M | partial: images open with `hdiutil`. Not opened in Finder | [Mac D7](../docs/legacy/xxplorer/backlog-mac.md#d--disks-images-and-time-machine) |
| MAC-D8 | Make Disk Usage right on APFS. | The total for `/` is within 2 % of `diskutil`'s. | P2 | M | partial: built. The check needs a run from the app with Full Disk Access | [Mac D8](../docs/legacy/xxplorer/backlog-mac.md#d--disks-images-and-time-machine) |
| MAC-D10 | Restore from Time Machine. | An item comes back without opening Time Machine. | P2 | M | partial: built without a backup disk. Local snapshots are only listed, because mounting one needs root | [Mac D10](../docs/legacy/xxplorer/backlog-mac.md#d--disks-images-and-time-machine), [spike](spikes/mac-time-machine/RESULTS.md) |
| MAC-D9, MAC-D11 | Look at the clean-up rules and drive health at the Mac. | Sizes show first, only rebuildable things are ticked, and the Drive tab hides what can't be read. | P2–P3 | S | partial: built and tested without a screen | [Mac D9, D11](../docs/legacy/xxplorer/backlog-mac.md#d--disks-images-and-time-machine) |
| MAC-E4 | Import from camera cards. | Importing a card twice copies only new photos; pairs stay together; nothing is deleted unless asked and checked. | P2 | M | partial 2026-12-15: built and tested, not with a real card. Import Photos… in the menu of a drive with `DCIM` (and of a folder holding one): new groups only (a ledger), pairs and sidecars together, by month, by day or in one folder, each copy compared before it is named; deleting from the card is optional and checked file by file; Eject when done. Engine tests 7/7, e2e `e4-photo-import.sh` 4/4. Also the engine phones need (PH4) | [Mac E4](../docs/legacy/xxplorer/backlog-mac.md#e--external-drives-cameras-and-other-devices) |
| MAC-E5 | Import from a camera on a cable. | The camera is in the sidebar with thumbnails and imports like a card. | P2 | L | open: starts with a spike | [Mac E5](../docs/legacy/xxplorer/backlog-mac.md#e--external-drives-cameras-and-other-devices) |
| MAC-H6, MAC-E6 | Show iPhones and iPads. | Photos import with originals intact; what Apple keeps private is left to Finder, with a button. | P2 | L | open: built on MAC-E5 | [Mac H6](../docs/legacy/xxplorer/backlog-mac.md#h--system-integration), [E6](../docs/legacy/xxplorer/backlog-mac.md#e--external-drives-cameras-and-other-devices) |
| MAC-E7 | Browse Android phones. | Copies work both ways on two makers' phones, and pulling the cable says so. | P3 | L | open: starts with a spike | [Mac E7](../docs/legacy/xxplorer/backlog-mac.md#e--external-drives-cameras-and-other-devices) |
| MAC-E8 | Choose what happens when a device is plugged in. | Nothing, open or import, remembered per device; nothing by default. | P3 | M | open | [Mac E8](../docs/legacy/xxplorer/backlog-mac.md#e--external-drives-cameras-and-other-devices) |
| MAC-E9 | Explain drives the Mac can't write or read. | NTFS says read-only before a copy; an unreadable drive is listed with the reason and can be ejected. | P3 | S | partial 2026-12-15: built; seen on the Mac with NTFS and Linux disk images, not on screen. A read-only drive (NTFS on a Mac, a locked card) refuses copies, moves off it, new items and drops before they start, with a lock in the path bar, as read-only shares do. Linux, LUKS and LVM partitions are listed on a Mac with the reason and Eject | [Mac E9](../docs/legacy/xxplorer/backlog-mac.md#e--external-drives-cameras-and-other-devices) |

### macOS: files and cloud folders

Aim: nothing Finder would have kept is lost, and nothing is downloaded by accident. The stories are built; these are their checks with real apps and accounts.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| MAC-F3 | Check the Trash against Finder. | An item trashed in either app shows in both, and Put Back works both ways. | P0 | L | partial: built and tested. Needs Full Disk Access and a person | [Mac F3](../docs/legacy/xxplorer/backlog-mac.md#f--files-and-data-safety) |
| MAC-F7 | Check renames with Pages and iCloud. | Renaming an open document in iCloud makes no conflict copy. | P1 | M | partial: built | [Mac F7](../docs/legacy/xxplorer/backlog-mac.md#f--files-and-data-safety) |
| MAC-F5, MAC-F6 | Check name rules and `._` files on SMB. | Case, accents and companion files behave on a share as on local disks. | P1 | M, S | partial: tested on local disks and images | [Mac F5, F6](../docs/legacy/xxplorer/backlog-mac.md#f--files-and-data-safety) |
| MAC-C2 | Check cloud status against Finder. | States match for iCloud Drive and one other provider, live. | P1 | M | partial: built | [Mac C2](../docs/legacy/xxplorer/backlog-mac.md#c--icloud-drive-and-other-cloud-folders) |
| MAC-C3, MAC-C5 | Check downloads and deletes on real iCloud files. | Each command changes the state Finder shows; a cancelled copy leaves no partial file. | P1–P2 | S | partial: tested with a pretend provider | [Mac C3, C5](../docs/legacy/xxplorer/backlog-mac.md#c--icloud-drive-and-other-cloud-folders) |
| MAC-C4 | Check cloud folders in the sidebar. | App folders have friendly names, and Dropbox, Google Drive or OneDrive has its icon. | P1 | S | partial: seen on Linux with pretend folders | [Mac C4](../docs/legacy/xxplorer/backlog-mac.md#c--icloud-drive-and-other-cloud-folders) |
| MAC-C6 | Check iCloud sharing. | The system's sheet manages a really shared folder. | P2 | M | partial: built | [Mac C6](../docs/legacy/xxplorer/backlog-mac.md#c--icloud-drive-and-other-cloud-folders) |

### macOS: look, search and Finder features

Aim: nothing feels foreign to someone who uses Finder all day. All of this is built and tested without a screen.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| MAC-A2, MAC-A6, MAC-A7, MAC-A8, MAC-A9, MAC-A10, MAC-A11, MAC-A12, MAC-A15 | Go through the window, Dock, trackpad, icons and text fields at the Mac. | Full screen, tiling and double-click; live system settings; swipes and pinch; the Dock menu; dragging the title's icon into Terminal; icons as in Finder; Japanese input and held keys; Spaces and a second display; sounds. | P1–P2 | — | partial: the source marks these done, but "nobody has looked at it on the Mac's own screen yet" | [Mac A](../docs/legacy/xxplorer/backlog-mac.md#a--looks-and-behaves-like-a-mac-app), [checks](../docs/legacy/xxplorer/backlog-mac.md#6-checks-on-a-real-mac) |
| MAC-S1, MAC-S2, MAC-S3, MAC-S4, MAC-S5, MAC-S9, MAC-S10, MAC-S11, MAC-S13, MAC-S15 | Go through tags, Open With, Get Info and the rest of Finder's features at the Mac. | Each does on the screen what its story says; tags and comments go both ways with Finder. | P1–P2 | — | partial: tested without a screen | [Mac S](../docs/legacy/xxplorer/backlog-mac.md#s--finder-features-people-expect), [checks](../docs/legacy/xxplorer/backlog-mac.md#6-checks-on-a-real-mac) |
| MAC-S6 | Share by AirDrop. | A file arrives on an iPhone. | P1 | M | partial: the menu is built. AirDrop to a phone was not tried | [Mac S6](../docs/legacy/xxplorer/backlog-mac.md#s--finder-features-people-expect) |
| MAC-S7 | Run services and Quick Actions. | A custom Automator service and "New Terminal at Folder" run on a selection. | P1 | M | partial: built. No service was run on the screen | [Mac S7](../docs/legacy/xxplorer/backlog-mac.md#s--finder-features-people-expect) |
| MAC-S8 | Install apps that need administrator rights. | It asks when they are needed. | P1 | S | partial: installing by drag works. The rights wait for MAC-P5 | [Mac S8](../docs/legacy/xxplorer/backlog-mac.md#s--finder-features-people-expect) |
| MAC-S12 | Paste from Universal Clipboard. | A picture copied on a phone pastes as a file. | P2 | S | partial: everything else in the story is built | [Mac S12](../docs/legacy/xxplorer/backlog-mac.md#s--finder-features-people-expect) |
| MAC-S14 | Open tabs in more terminals. | Each terminal that allows tabs can open one. | P2 | S | partial: Terminal and iTerm only; only they offer a service for it | [Mac S14](../docs/legacy/xxplorer/backlog-mac.md#s--finder-features-people-expect) |
| MAC-Q1, MAC-Q2, MAC-Q5, MAC-Q6, MAC-Q7 | Go through previews, Gallery and text in pictures at the Mac. | 5,000 photos scroll smoothly; a Keynote, HEIC, PDF and MP4 show on Space; Gallery feels instant with RAW; text can be selected with the mouse; a pair moves together. | P1–P3 | — | partial: tested without a screen, and with no RAW photo | [Mac Q](../docs/legacy/xxplorer/backlog-mac.md#q--quick-look-previews-and-thumbnails) |
| MAC-X2, MAC-X3 | Check search menus and Smart Folders. | The menus and typed terms agree; a Smart Folder made in Finder gives the same results. | P1–P2 | — | partial: built. None made in Finder was at hand | [Mac X2, X3](../docs/legacy/xxplorer/backlog-mac.md#x--search) |
| MAC-A14 | Finish the view options. | Icon spacing can be set. | P2 | M | partial: the source also lists grouping by tags as left, but `xx-core/src/group.rs` has it | [Mac A14](../docs/legacy/xxplorer/backlog-mac.md#a--looks-and-behaves-like-a-mac-app) |
| MAC-A16 | Walk through the app with VoiceOver. | Every step of [the script](docs/mac-voiceover.md) is announced, and Full Keyboard Access works. | P2 | M | partial: the script is written. Nobody has gone through it | [Mac A16](../docs/legacy/xxplorer/backlog-mac.md#a--looks-and-behaves-like-a-mac-app) |
| MAC-A17 | Lay the window out right to left. | — | P2 | S | partial: dates and sizes are done. GPUI has no right-to-left layout | [Mac A17](../docs/legacy/xxplorer/backlog-mac.md#a--looks-and-behaves-like-a-mac-app) |

### macOS: archives and Convert

Aim: both work on a clean Mac without Homebrew.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| MAC-Z1 | Bundle libarchive 3.8 or later. | The RAR5 test passes on a clean Mac. | P1 | M | done 2026-12-16, except a run on a Mac without Homebrew. `scripts/fetch-libarchive.sh` fetches 3.8.10 (pinned SHA-256, signature checked once by hand); `xx-archive/build.rs` builds it static into the Mac binary with the SDK's zlib, bzip2, iconv and libxml2 and the zstd and liblzma that `zstd-sys` and `lzma-sys` compile. The bundle script requires it and refuses a program that links anything from Homebrew. On the Mac all 24 extract tests pass (RAR5 and lzip included); the release bundle's three programs link only `/usr/lib` and system frameworks. Homebrew's `7zz` was already found | [Mac Z1](../docs/legacy/xxplorer/backlog-mac.md#z--archives-and-convert) |
| MAC-Z2 | Handle Mac zips. | An app zip extracts with a valid signature; a clean zip has no `._` files. | P1 | S | done 2026-12-16. Extracting on a Mac folds AppleDouble metadata back into the items (Finder's `__MACOSX`, `._` files beside items, a tar's pax attributes or `--mac-metadata`), keeping a `._` file that isn't one. Compress ▸ offers "ZIP" (keeps metadata as Finder does) and "ZIP for Other Systems" (no `__MACOSX`, `.DS_Store` or `._` files). `tests/mac_archives.rs` checks both against `ditto` and an ad-hoc signed app against `codesign --strict`. Linux is unchanged | [Mac Z2](../docs/legacy/xxplorer/backlog-mac.md#z--archives-and-convert) |
| MAC-Z3 | Keep quarantine when extracting. | Gatekeeper checks an extracted app as it would Finder's. | P1 | S | done 2026-12-16 as Archive Utility does it: everything extracted from an archive with a quarantine mark gets the same mark, a single decompressed file too (tested). Not tried: opening such an app, to see Gatekeeper's prompt | [Mac Z3](../docs/legacy/xxplorer/backlog-mac.md#z--archives-and-convert) |
| MAC-Z4 | Read Apple's formats. | `.aar` and `.xip` extract with signatures checked; `.pkg` contents, and `.dmg` if practical. | P2 | S | partial 2026-12-16: on a Mac `.aar` goes to `aa`, `.xip` to `xip` and `.pkg` to `pkgutil --expand-full` (payloads unpacked), after `pkgutil --check-signature`, whose verdict is shown; a broken or untrusted signature stops the job. Tested with `.aar`, an unsigned and a damaged `.pkg`. Not tested: a signed package or any `.xip` (none at hand). Not done: `.dmg` without mounting | [Mac Z4](../docs/legacy/xxplorer/backlog-mac.md#z--archives-and-convert) |
| MAC-Z5 | Convert without Homebrew. | Common conversions work on a clean Mac, with VideoToolbox presets. | P2 | L | done 2026-12-16, except on a Mac that really has no Homebrew (tested with a search path of /usr/bin and /bin). Without libvips, photos convert through `xx-imageio`, an ImageIO helper shipped in the app (JPEG, HEIC, PNG, TIFF, and AVIF where macOS writes it; resize by longest edge; metadata kept or dropped by category). Without FFmpeg, movies convert through `avconvert` (H.264, H.265, ProRes 422; trim, size limit, metadata). With FFmpeg, VideoToolbox H.264, H.265, H.265 10-bit and ProRes are hardware encoders with their own presets; MOV is a new container for ProRes. What the native tools can't do is refused with the reason. `xx-convert/tests/apple.rs` | [Mac Z5](../docs/legacy/xxplorer/backlog-mac.md#z--archives-and-convert) |
| MAC-Z6 | Detect HDR without FFmpeg. | iPhone HDR clips are labelled, and the media test passes with FFmpeg 9.0.2. | P2 | S | done 2026-12-16, except a real iPhone clip. Video colour that FFprobe leaves out or calls "unknown" is read from the file: the `colr` box, else the HEVC stream's own header (`xx-convert/src/mp4_colour.rs`). Measured: 9.0.2 loses HLG by writing an "unspecified" `colr` box and believing it. `hlg_clips_are_labelled_even_where_ffprobe_drops_the_tags` passes on the Mac with 9.0.2; the older HDR filter test still skips there (no `zscale`) | [Mac Z6](../docs/legacy/xxplorer/backlog-mac.md#z--archives-and-convert) |

### Windows: bring the old branch over

Aim: no finished Windows work is stranded. The file manager has no Windows code in this tree: the import of 9 December was a snapshot of `m6-devices-network-archives`, which lacks the last two commits of the old repository (`1134c04` and `dc87324`, "0.2.0"). They hold a `windows` CI job, the crate `xx-winapi`, a preview app and an updated backlog with evidence for about forty stories. In the Windows epics below, "old branch" means those commits, in `~/Projects/.pre-xcalibur/xxplorer`. Nothing of it was run for this file.

Priorities here are gates: P0 blocks the Alpha, P1 the Beta, P2 parity, and P3 follows later. The [release gates](../docs/legacy/xxplorer/backlog-windows.md#7-release-gates) and the [parity ledger](../docs/legacy/xxplorer/backlog-windows.md#3-feature-parity-ledger) are in the source, and so are the test names (T-…).

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| XXPLORER-N6 | Port the old Windows branch into this tree. | `1134c04` and `dc87324` are merged by subject, Linux and the Mac still pass, the Windows job runs, and the rows below are updated. | — | — | new | [docs/migration.md](../docs/migration.md) lists both commits as "Port to `xxplorer/`". The plan's [log of 2026-12-14](plan.md#11-decision-log) took six Linux changes from them and left the Windows part. 295 files change, and the Mac work has since touched many of them. |

### Windows: governance

Aim: the port is agreed, and its choices are written down.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| WIN-001 | Record the Windows port in the plan, with links to the ledger and the gates. | §11 records the Windows port decision and links to this ledger and §7. | P0 | S | partial: recorded in the old branch's plan. This tree's plan has no such row | [Windows E0](../docs/legacy/xxplorer/backlog-windows.md#e0-governance) |
| WIN-002 | Keep a register of decisions WIN-DEC1 to 20 and close each before its gate. | Each decision has a §11 row with an owner role. | P0 | S | partial: the old branch has the register; all twenty decisions are still open there | [Windows E0](../docs/legacy/xxplorer/backlog-windows.md#e0-governance) · Needs WIN-001 |

### Windows: build and dependencies

Aim: the workspace builds on Windows without changing Linux.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| WIN-B01 | Move wl-clipboard-rs, wayland-*, fuser, gio, zbus and Linux rustix features under `[target.'cfg(target_os="linux")']` (or `cfg(unix)` where macOS applies). Exclude or gate the `spikes` member on Windows. | `cargo tree --target x86_64-pc-windows-msvc` lists none of them. The Linux `cargo tree -e normal` resolution set is unchanged. | P0 | M | partial: old branch done. Here the Mac port gated gio, fuser, wl-clipboard and Wayland; zbus, rustix and the spikes are not | [Windows E1](../docs/legacy/xxplorer/backlog-windows.md#e1-build-and-dependency-gating) |
| WIN-B02 | Per-crate `sys/{unix,windows}.rs` seams. One headless `xx-winapi` crate holds the audited Win32/COM unsafe code. No GPUI in it. | The GPUI rule in `AGENTS.md` still holds (`cargo tree -i gpui-pre` shows only xx-ui and xxplorer). | P0 | M | partial: old branch has `xx-winapi` and the first seams | [Windows E1](../docs/legacy/xxplorer/backlog-windows.md#e1-build-and-dependency-gating) · Needs WIN-B01 |
| WIN-B03 | Pin `windows`/`windows-sys` exactly to the version GPUI resolves. Add Windows targets to deny.toml `[graph]`. | `cargo tree -d --target …windows…` shows one `windows` version. cargo-deny passes. | P0 | S | open | [Windows E1](../docs/legacy/xxplorer/backlog-windows.md#e1-build-and-dependency-gating) · Needs WIN-B07 |
| WIN-B04 | SQLite `bundled` for Windows only. | Builds on a clean runner. SQLite version logged in About. | P0 | S | partial: old branch bundles SQLite on Windows. The About line was not checked | [Windows E1](../docs/legacy/xxplorer/backlog-windows.md#e1-build-and-dependency-gating) · Needs WIN-B01 |
| WIN-B05 | libarchive for Windows (WIN-DEC5): pinned version and codecs, `#[link]` made target-conditional, licence inventory. | All `crates/xx-archive` tests pass on Windows. `archive_version_string` equals the pin. | P0 | L | open | [Windows E1](../docs/legacy/xxplorer/backlog-windows.md#e1-build-and-dependency-gating) · Needs WIN-DEC5 |
| WIN-B06 | Windows `cargo check/test` allowlist, growing to the full workspace. Candidates for first (unverified): xx-watch, xx-preview, xx-image. | The CI allowlist only grows. The full workspace is green at Alpha. | P0 | M | partial: old branch: an allowlist of crates, 49 tests passing in a Windows 11 VM | [Windows E1](../docs/legacy/xxplorer/backlog-windows.md#e1-build-and-dependency-gating) · Needs WIN-B01 |
| WIN-B07 | Spike `spikes/win-gpui/RESULTS.md`: the xx-ui shell window on pinned gpui-pre. Check drop-in, drag-out, `open_url(file://)`, text clipboard, IME, CSD hit-test and Snap, AccessKit to UIA, OLE init. | RESULTS lists a verdict per capability, with an upstream-patch plan for any gap. | P0 | M | partial: old branch: run in the VM. The pinned GPUI can't drag files out to Explorer; a real IME session is untested | [Windows E1](../docs/legacy/xxplorer/backlog-windows.md#e1-build-and-dependency-gating) · Needs WIN-B01 |
| WIN-B08 | Resource and manifest: icon, version info, `longPathAware`, PerMonitorV2, `asInvoker`, supportedOS. | `mt.exe`/sigcheck dump shows each entry. | P0 | S | open | [Windows E1](../docs/legacy/xxplorer/backlog-windows.md#e1-build-and-dependency-gating) · Needs WIN-B06 |

### Windows: paths and identity

Aim: any Windows name survives, and a swapped file is noticed.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| WIN-P01 | `xx_core` Windows path helpers: display vs I/O form, UNC, drive-relative, device-path refusal, name validation. | T-PATH-01/02 and T-NAME-02 pass. No `\\?\` is visible in the UI. | P0 | M | partial: old branch has the path and name helpers. Long paths in copy, Trash, extract, search and Disk Usage are left | [Windows E2](../docs/legacy/xxplorer/backlog-windows.md#e2-path-and-identity-model) · Needs WIN-B02 |
| WIN-P02 | `same_name` with per-directory case query, used by conflicts, keep-both, merge, extract and rename. | T-CASE-01..04. | P1 | M | partial: old branch: wired into rename. Conflicts, keep both, merge and extract are left | [Windows E2](../docs/legacy/xxplorer/backlog-windows.md#e2-path-and-identity-model) · Needs WIN-P01 |
| WIN-P03 | Windows `Stamp`/identity (volume serial + `FILE_ID_128` + times), with a weak-identity flag. | T-ID-01. Recheck refuses a swapped file. | P0 | M | partial: old branch has identity handles and strict rechecks | [Windows E2](../docs/legacy/xxplorer/backlog-windows.md#e2-path-and-identity-model) · Needs WIN-B02 |
| WIN-P04 | Entry metadata: attributes, reparse tag, owner SID. `owner/group/mode` become optional on Windows. Attribute and Owner columns. | List columns render. Sorting is stable. Linux Entry tests unchanged. | P0 | M | open | [Windows E2](../docs/legacy/xxplorer/backlog-windows.md#e2-path-and-identity-model) · Needs WIN-P03 |
| WIN-P05 | Hidden rules: HIDDEN and SYSTEM attributes, dotfile rule per WIN-DEC11. | The S1 settings e2e equivalent passes. | P1 | S | open | [Windows E2](../docs/legacy/xxplorer/backlog-windows.md#e2-path-and-identity-model) · Needs WIN-P04 |
| WIN-P06 | Reparse and placeholder policy across ops, DU, search, thumbnails and meta. | T-REPARSE-01. A placeholder hydration counter stays at 0 (manual T-CLOUD-01). | P0 | M | open | [Windows E2](../docs/legacy/xxplorer/backlog-windows.md#e2-path-and-identity-model) · Needs WIN-P04 |

### Windows: settings and state

Aim: the same files work on both systems.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| WIN-C01 | Tagged path codec replacing raw-byte persistence: journal `tree::Bytes`, session BLOBs, views, frecency, tags, pinned, searches, servers, DU cache, gallery index. | Linux golden fixtures are byte-identical. T-NAME-01 round trip. | P0 | L | partial: old branch covers the session, views, tags, searches, servers, Gallery and Disk Usage cache. The transfer journal and persistent undo are left | [Windows E3](../docs/legacy/xxplorer/backlog-windows.md#e3-persistence-and-configuration) · Needs WIN-P01, WIN-R02 |
| WIN-C02 | One `dirs` seam (Known Folders on Windows) replacing scattered `XDG_*` reads. | The location table in §4 holds. Linux paths unchanged (test). | P0 | M | partial: old branch done, checked in the preview | [Windows E3](../docs/legacy/xxplorer/backlog-windows.md#e3-persistence-and-configuration) · Needs WIN-B02 |
| WIN-C03 | Schema versions and migration with backup. Clear downgrade refusal. | T-MIG-01: an alpha→beta upgrade keeps settings, session and pending jobs. | P1 | M | open | [Windows E3](../docs/legacy/xxplorer/backlog-windows.md#e3-persistence-and-configuration) · Needs WIN-C01 |
| WIN-C04 | Windows settings surface: hide Linux-only options (service menus, Plasma, `.hidden` wording), add Windows equivalents. | Every Settings page is reviewed. No dead toggles. | P1 | M | open | [Windows E3](../docs/legacy/xxplorer/backlog-windows.md#e3-persistence-and-configuration) · Needs WIN-C02 |

### Windows: file operations

Aim: the same promises as on Linux: nothing lost, everything resumable.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| WIN-O01 | Windows `Dir`/`PinnedDir`: handle-relative (WIN-DEC13), no-follow, staging `.xxpart-*` marked hidden and not indexed. | The existing ops test suite, ported, passes on NTFS. | P0 | XL | partial: old branch has the pinned folders and stages. The transfer engine and the full test suite are left | [Windows E4](../docs/legacy/xxplorer/backlog-windows.md#e4-file-operation-engine-cratesxx-ops) · Needs WIN-P03, WIN-C01 |
| WIN-O02 | No-replace publish and folder claims, with FAT/SMB quirk detection. | T-OPS-01. Never overwrites. | P0 | L | partial: old branch publishes without replacing, and refuses FAT32, exFAT and SMB before writing | [Windows E4](../docs/legacy/xxplorer/backlog-windows.md#e4-file-operation-engine-cratesxx-ops) · Needs WIN-O01 |
| WIN-O03 | Confirmed overwrite through journaled quarantine. | Kill at every step recovers. One of old or new is always under a recoverable name. | P0 | L | partial: old branch has the recovery journal. Wiring it into transfers is left | [Windows E4](../docs/legacy/xxplorer/backlog-windows.md#e4-file-operation-engine-cratesxx-ops) · Needs WIN-O02 |
| WIN-O04 | Durability and the "can't confirm" flag. | T-DUR-01. | P0 | M | partial: old branch records flushes and the flag. Whole-folder barriers are left | [Windows E4](../docs/legacy/xxplorer/backlog-windows.md#e4-file-operation-engine-cratesxx-ops) · Needs WIN-O01 |
| WIN-O05 | Copy fidelity: times including creation, attributes, ADS including `Zone.Identifier`, sparse, EFS warning, ACL policy (Explorer: inherit on copy, keep on same-volume move), dropped-metadata report. ReFS block cloning optional. | T-MOTW-01. Fidelity matrix per filesystem. | P0 | L | partial: old branch copies single files with streams and sparse blocks. Folders are left | [Windows E4](../docs/legacy/xxplorer/backlog-windows.md#e4-file-operation-engine-cratesxx-ops) · Needs WIN-O01 |
| WIN-O06 | Cross-volume move. Quota-aware free space with cluster rounding. | T-OPS-02. Preflight refuses before the first write. | P0 | M | partial: old branch moves single files. Folders are left | [Windows E4](../docs/legacy/xxplorer/backlog-windows.md#e4-file-operation-engine-cratesxx-ops) · Needs WIN-O02 |
| WIN-O07 | Win32 error taxonomy, holder names, bounded transient retry. | T-LOCK-01. "Skip all N like this" works. | P0 | M | partial: old branch done in the engine. The error card is left | [Windows E4](../docs/legacy/xxplorer/backlog-windows.md#e4-file-operation-engine-cratesxx-ops) · Needs WIN-O01 |
| WIN-O08 | Permanent delete: read-only handling after confirmation, no reparse follow. | T-REPARSE-01: the target outside the tree is untouched. | P0 | M | partial: old branch done in the engine. The dialog is left | [Windows E4](../docs/legacy/xxplorer/backlog-windows.md#e4-file-operation-engine-cratesxx-ops) · Needs WIN-P06 |
| WIN-O09 | Create link: symlink when allowed, else `.lnk` shortcut. Undo. | Behaviour asserted with and without Developer Mode. | P1 | M | partial: old branch done with Developer Mode off. The other case is left | [Windows E4](../docs/legacy/xxplorer/backlog-windows.md#e4-file-operation-engine-cratesxx-ops) · Needs WIN-O02 |
| WIN-O10 | AttributeJob on Windows: journaled recursive attribute edits. ACL edits per WIN-DEC10. | Retry/Skip after a crash, as in `crates/xx-ops/tests/attributes.rs`. | P1 | M | partial: old branch done in the engine. Properties and WIN-DEC10 are left | [Windows E4](../docs/legacy/xxplorer/backlog-windows.md#e4-file-operation-engine-cratesxx-ops) · Needs WIN-O01 |
| WIN-O11 | New file from ShellNew and the Templates known folder. | The New ▸ menu lists system templates. | P1 | S | partial: old branch done, checked in the preview | [Windows E4](../docs/legacy/xxplorer/backlog-windows.md#e4-file-operation-engine-cratesxx-ops) · Needs WIN-S04 |
| WIN-O12 | Port the fault-injection suite: Win32 codes, TerminateProcess resume, `flock`→`LockFileEx`, non-inheritable handles. | ENOSPC/EIO/EACCES analogues and kill-resume pass in CI. | P0 | M | partial: old branch done in the VM. It never ran in hosted CI | [Windows E4](../docs/legacy/xxplorer/backlog-windows.md#e4-file-operation-engine-cratesxx-ops) · Needs WIN-O01 |
| WIN-O13 | Inline and batch rename on Windows, including case-only. | T-CASE-02. | P1 | S | partial: old branch done, checked in the preview | [Windows E4](../docs/legacy/xxplorer/backlog-windows.md#e4-file-operation-engine-cratesxx-ops) · Needs WIN-P02 |

### Windows: Recycle Bin and undo

Aim: deletes can always be undone, or are asked about.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| WIN-T01 | `Trash` seam. Windows backend on an STA worker with no shell UI. Record the recycled item. | T-TRASH-01. Undo restores the original path. | P0 | L | partial: old branch done, checked on NTFS | [Windows E5](../docs/legacy/xxplorer/backlog-windows.md#e5-recycle-bin-and-undo) · Needs WIN-O01, WIN-B07 |
| WIN-T02 | Recycle Bin view (original location, date deleted), restore, empty with our confirmation. | B8 columns equivalent. T-TRASH-02. | P1 | L | partial: old branch done, checked in the preview | [Windows E5](../docs/legacy/xxplorer/backlog-windows.md#e5-recycle-bin-and-undo) · Needs WIN-T01 |
| WIN-T03 | No-recycle destinations ask "Delete permanently?". | T-TRASH-03 on SMB and an oversize item. Never silent. | P0 | M | partial: old branch done, checked on SMB and with an oversize file | [Windows E5](../docs/legacy/xxplorer/backlog-windows.md#e5-recycle-bin-and-undo) · Needs WIN-T01 |
| WIN-T04 | Persistent undo with Windows identities across restart. | Ctrl+Z after restart passes (m4-ops equivalent). | P1 | M | open | [Windows E5](../docs/legacy/xxplorer/backlog-windows.md#e5-recycle-bin-and-undo) · Needs WIN-T01, WIN-C03 |
| WIN-T05 | Explorer interop both ways. | T-TRASH-04/05. | P1 | S | partial: old branch: xxplorer restores Explorer's items. Explorer can't yet restore ours to the true folder | [Windows E5](../docs/legacy/xxplorer/backlog-windows.md#e5-recycle-bin-and-undo) · Needs WIN-T02 |

### Windows: listing and watching

Aim: folders open fast and stay current.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| WIN-L01 | Streaming listing without a per-entry open. | Benchmark B-LIST meets the budget. | P0 | M | open | [Windows E6](../docs/legacy/xxplorer/backlog-windows.md#e6-listing-and-watching) · Needs WIN-P04 |
| WIN-L02 | Watcher verification: overflow, renames, deletion and prompt release of watched handles. Extend the test to SMB when that backend lands. | T-WATCH-01 passes locally at Alpha. Closing a watch releases its handle. WIN-H03 verifies physical eject, and WIN-N01 verifies SMB. | P0 | M | open | [Windows E6](../docs/legacy/xxplorer/backlog-windows.md#e6-listing-and-watching) · Needs WIN-L01 |
| WIN-L03 | Network refresh fallback and cancellable blocked I/O. | T-SMB-01: the UI stays responsive (frame-time probe). | P1 | M | open | [Windows E6](../docs/legacy/xxplorer/backlog-windows.md#e6-listing-and-watching) · Needs WIN-L02 |
| WIN-L04 | Volume info and free space. Mount-point detection replaces `st_dev`. | Status bar free space matches `GetDiskFreeSpaceExW`. | P0 | S | open | [Windows E6](../docs/legacy/xxplorer/backlog-windows.md#e6-listing-and-watching) · Needs WIN-P03 |

### Windows: shell integration

Aim: Windows opens xxplorer, and xxplorer opens everything else.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| WIN-S01 | Single instance over a per-user, per-session named pipe with a DACL, remote clients rejected, foreground handoff. `Locations` hook. Own pipe for `xxdu`. | m1-dbus-cli equivalent passes in under 100 ms. A second user's process can't connect. | P0 | M | partial: old branch: a second launch takes 88.2 ms. Production tabs and the second-user check are left | [Windows E7](../docs/legacy/xxplorer/backlog-windows.md#e7-shell-integration) · Needs WIN-C02 |
| WIN-S02 | CLI: `--select/--new-tab/--new-window`, `file:` UNC, drive-relative. | argv table test. | P0 | S | partial: old branch done, except that a new tab opens a window | [Windows E7](../docs/legacy/xxplorer/backlog-windows.md#e7-shell-integration) · Needs WIN-P01, WIN-S01 |
| WIN-S03 | Open, Open with (with icons), Choose another app. Show the current default. No programmatic default setting. | T-SHELL-01..03. | P0 | L | open | [Windows E7](../docs/legacy/xxplorer/backlog-windows.md#e7-shell-integration) · Needs WIN-B07 |
| WIN-S04 | Kind and MIME mapping (WIN-DEC20): associations, friendly type name, PerceivedType, content sniffing. | The Kind column and archive detection agree with the Linux fixtures. | P1 | M | open | [Windows E7](../docs/legacy/xxplorer/backlog-windows.md#e7-shell-integration) · Needs WIN-DEC20 |
| WIN-S05 | Shell icons for Open with and the "System" icon style. | Screenshot test at 100% and 200%. | P1 | M | open | [Windows E7](../docs/legacy/xxplorer/backlog-windows.md#e7-shell-integration) · Needs WIN-S03 |
| WIN-S06 | Executables policy for PE/script types. ShellExecute only. Never `cmd /c` with untrusted arguments. | The S24 e2e equivalent passes. SmartScreen appears for a MOTW-marked exe (manual). | P1 | S | open | [Windows E7](../docs/legacy/xxplorer/backlog-windows.md#e7-shell-integration) · Needs WIN-S03 |
| WIN-S07 | Terminal (wt → PowerShell → cmd), address-bar commands, `shell:` Known Folder names. | Each command opens in the folder. Tools resolved to absolute paths. | P1 | S | partial: old branch has Open Terminal Here and the choice of terminal. The address-bar parts were not checked | [Windows E7](../docs/legacy/xxplorer/backlog-windows.md#e7-shell-integration) · Needs WIN-S03 |
| WIN-S08 | Spike, then implement, shell context-menu verbs (equivalent of KDE service menus, WIN-DEC8). | Static verbs plus at least one IExplorerCommand handler invoked. A crashing handler doesn't kill the UI. | P2 | L | open | [Windows E7](../docs/legacy/xxplorer/backlog-windows.md#e7-shell-integration) · Needs WIN-DEC8 |
| WIN-S09 | Opt-in, reversible "Open folders with xxplorer" (per-user verb). Revert restores Explorer. | Registry diff is exactly as documented. Uninstall removes it. | P2 | M | open | [Windows E7](../docs/legacy/xxplorer/backlog-windows.md#e7-shell-integration) · Needs WIN-K01 |
| WIN-S10 | Taskbar progress, toasts with actions. In-app job cards unchanged. | B5/N9 equivalence tests. | P1 | M | open | [Windows E7](../docs/legacy/xxplorer/backlog-windows.md#e7-shell-integration) · Needs WIN-K01 |
| WIN-S11 | Resume and network-change recheck. | The share banner clears after resume. | P2 | S | open | [Windows E7](../docs/legacy/xxplorer/backlog-windows.md#e7-shell-integration) · Needs WIN-N03 |
| WIN-S12 | Send to: drives, other pane, Desktop shortcut (`.lnk`), Bluetooth (Windows' own sender). KDE Connect spike. | send-to equivalent passes. KDE Connect verdict recorded. | P2 | M | open | [Windows E7](../docs/legacy/xxplorer/backlog-windows.md#e7-shell-integration) · Needs WIN-O09 |

### Windows: clipboard and drag and drop

Aim: files move between xxplorer, Explorer and other apps.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| WIN-D01 | File clipboard: CF_HDROP, Preferred DropEffect, Shell IDList, text. Cut and paste handshake with Explorer. | m4-clipboard equivalent with Explorer, both directions, copy and cut. | P0 | L | open | [Windows E8](../docs/legacy/xxplorer/backlog-windows.md#e8-clipboard-and-drag-and-drop) · Needs WIN-B07 |
| WIN-D02 | Virtual-file paste and drop into the job engine. | T-VIRT-01 (Outlook manual, browser image automated). | P1 | L | open | [Windows E8](../docs/legacy/xxplorer/backlog-windows.md#e8-clipboard-and-drag-and-drop) · Needs WIN-D01, WIN-O02 |
| WIN-D03 | Drop in from Explorer, Explorer modifier semantics or the Dolphin-style menu setting, spring-loading. | B9 equivalent passes. | P0 | M | open | [Windows E8](../docs/legacy/xxplorer/backlog-windows.md#e8-clipboard-and-drag-and-drop) · Needs WIN-B07 |
| WIN-D04 | Drag out to Explorer, browsers and mail. Record the drop effect. | Upload into a browser and drop into Explorer both verified. | P1 | L | open | [Windows E8](../docs/legacy/xxplorer/backlog-windows.md#e8-clipboard-and-drag-and-drop) · Needs WIN-B07 |
| WIN-D05 | Integrity-level (UIPI) drag message. | Dragging to an elevated app shows an explanation. | P2 | S | open | [Windows E8](../docs/legacy/xxplorer/backlog-windows.md#e8-clipboard-and-drag-and-drop) · Needs WIN-D03 |

### Windows: thumbnails, preview and metadata

Aim: the same previews, with hostile files kept away from the app.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| WIN-V01 | Thumbnail helper under a Job Object (512 MB, 20 s CPU, kill-on-close, low priority, no error dialogs). | A malicious-image fixture kills the helper, not the UI. | P0 | M | open | [Windows E9](../docs/legacy/xxplorer/backlog-windows.md#e9-thumbnails-preview-and-metadata) · Needs WIN-B06 |
| WIN-V02 | Shell thumbnail providers inside the helper's STA. Cache decision WIN-DEC7. Network and cloud off by default. | Video, PDF and Office thumbnails appear. No hydration. | P1 | L | open | [Windows E9](../docs/legacy/xxplorer/backlog-windows.md#e9-thumbnails-preview-and-metadata) · Needs WIN-V01, WIN-DEC7 |
| WIN-V03 | Quick Look, inspector and rich previews on Windows. | m5-preview-tour and rich-previews equivalents. | P1 | M | open | [Windows E9](../docs/legacy/xxplorer/backlog-windows.md#e9-thumbnails-preview-and-metadata) · Needs WIN-V01 |
| WIN-V04 | xx-meta tool lookup through PATHEXT, identity cache key. | media-columns equivalent. | P1 | S | open | [Windows E9](../docs/legacy/xxplorer/backlog-windows.md#e9-thumbnails-preview-and-metadata) · Needs WIN-P03 |
| WIN-V05 | Properties: size on disk, attributes, effective access, native "Advanced security…" (WIN-DEC10), checksums, folder totals. | properties-tabs equivalent. | P1 | L | open | [Windows E9](../docs/legacy/xxplorer/backlog-windows.md#e9-thumbnails-preview-and-metadata) · Needs WIN-U01, WIN-DEC10 |
| WIN-V06 | Permissions doctor Windows causes (ACL, read-only, sharing, Controlled Folder Access, protected locations, offline, locked BitLocker). | One fixture per cause, each with the right explanation. | P2 | L | open | [Windows E9](../docs/legacy/xxplorer/backlog-windows.md#e9-thumbnails-preview-and-metadata) · Needs WIN-O07 |

### Windows: search, tags, places and recents

Aim: finding works with and without the Windows index.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| WIN-Q01 | Search walker volume-type skip. No placeholder hydration. Long paths. | `crates/xx-search/tests/search.rs` passes on Windows. | P0 | M | open | [Windows E10](../docs/legacy/xxplorer/backlog-windows.md#e10-search-tags-places-recents) · Needs WIN-P06 |
| WIN-Q02 | Windows Search index backend. Auto falls back to a walk. Indexer state shown. | search-index equivalent. Results marked "from index". | P2 | L | open | [Windows E10](../docs/legacy/xxplorer/backlog-windows.md#e10-search-tags-places-recents) · Needs WIN-Q01 |
| WIN-Q03 | Tags per WIN-DEC4, with reverse index and colours. | m7-tags equivalent. Fidelity across filesystems reported. | P2 | M | open | [Windows E10](../docs/legacy/xxplorer/backlog-windows.md#e10-search-tags-places-recents) · Needs WIN-DEC4 |
| WIN-Q04 | Places file, Known Folder defaults, optional Quick Access import (spike). | polish-b12 equivalent. | P1 | M | open | [Windows E10](../docs/legacy/xxplorer/backlog-windows.md#e10-search-tags-places-recents) · Needs WIN-C02 |
| WIN-Q05 | Recent from the Windows Recent `.lnk` folder, with no network resolution. Honour privacy settings. | m7-recent equivalent. Recent turned off in Windows means empty. | P2 | M | open | [Windows E10](../docs/legacy/xxplorer/backlog-windows.md#e10-search-tags-places-recents) · Needs WIN-P01 |
| WIN-Q06 | Saved searches, frecency, palette, pinned files, My Computer (drives and mapped shares), Gallery (Pictures and Camera Roll). | my-computer and gallery equivalents. | P1 | M | open | [Windows E10](../docs/legacy/xxplorer/backlog-windows.md#e10-search-tags-places-recents) · Needs WIN-C02, WIN-H01 |
| WIN-Q07 | Folders tree roots: This PC, drives, Home. | folders-tree equivalent. | P1 | S | open | [Windows E10](../docs/legacy/xxplorer/backlog-windows.md#e10-search-tags-places-recents) · Needs WIN-H01 |

### Windows: devices

Aim: drives appear, eject and format safely.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| WIN-H01 | Volumes, bus type, arrival and removal. | A USB stick appears within 2 s (CI uses a VHD). | P1 | M | open | [Windows E11](../docs/legacy/xxplorer/backlog-windows.md#e11-devices) · Needs WIN-B02 |
| WIN-H02 | Mount and unmount mapping: offline/eject; letterless volumes explained. | Documented substitution test. | P2 | S | open | [Windows E11](../docs/legacy/xxplorer/backlog-windows.md#e11-devices) · Needs WIN-H01 |
| WIN-H03 | Safe eject with handle release and veto reporting. | T-REMOVE-02: the veto names the process. | P1 | M | open | [Windows E11](../docs/legacy/xxplorer/backlog-windows.md#e11-devices) · Needs WIN-H01, WIN-L02 |
| WIN-H04 | BitLocker To Go unlock through the system UI. LUKS shown as unreadable (spike). | A locked stick unlocks. The passphrase never touches xxplorer logs. | P2 | M | open | [Windows E11](../docs/legacy/xxplorer/backlog-windows.md#e11-devices) · Needs WIN-H01 |
| WIN-H05 | Drive label rename (elevated helper only if required). | Label rename equivalent. | P2 | S | open | [Windows E11](../docs/legacy/xxplorer/backlog-windows.md#e11-devices) · Needs WIN-K01 |
| WIN-H06 | Format (WIN-DEC9): FAT32/exFAT/NTFS, typed confirmation, identity recheck, system disk refused. ext4/Btrfs/XFS/ZFS shown as unavailable with a reason. | format-drive equivalent on two sticks. | P2 | L | open | [Windows E11](../docs/legacy/xxplorer/backlog-windows.md#e11-devices) · Needs WIN-DEC9, WIN-K01 |
| WIN-H07 | Drive tools: health, Optimize, Check (WIN-DEC9). | drive-tools equivalent. | P2 | M | open | [Windows E11](../docs/legacy/xxplorer/backlog-windows.md#e11-devices) · Needs WIN-DEC9 |
| WIN-H08 | USB ZFS pools: detect and explain. OpenZFS-on-Windows spike. | Message shown. Nothing written. | P3 | S | open | [Windows E11](../docs/legacy/xxplorer/backlog-windows.md#e11-devices) |

### Windows: network

Aim: SMB first, then NFS and SFTP.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| WIN-N01 | SMB Connect to Server: sign-in sheet, guest, Remember through Credential Manager, wrong-password loop. | share-n3-n4-n8 equivalent. T-SEC-01. | P1 | L | open | [Windows E12](../docs/legacy/xxplorer/backlog-windows.md#e12-network) · Needs WIN-S01 |
| WIN-N02 | Share picker; NFS exports through `xx_sys::nfs`. | share-picker equivalent. | P1 | M | open | [Windows E12](../docs/legacy/xxplorer/backlog-windows.md#e12-network) · Needs WIN-N01 |
| WIN-N03 | Disconnect, dropped and recovered connections. | N8/N9 equivalence. | P1 | M | open | [Windows E12](../docs/legacy/xxplorer/backlog-windows.md#e12-network) · Needs WIN-L03 |
| WIN-N04 | Safe copies onto SMB: share probe ported, quirks recorded. | `crates/xx-ops/examples/share-probe.rs` passes against Samba and Windows SMB. | P1 | M | open | [Windows E12](../docs/legacy/xxplorer/backlog-windows.md#e12-network) · Needs WIN-O02 |
| WIN-N05 | NFS read-only through the Windows NFS client when present; otherwise instructions, never an auto-install. | share-nfs equivalent on Pro/Enterprise. | P2 | M | open | [Windows E12](../docs/legacy/xxplorer/backlog-windows.md#e12-network) · Needs WIN-N02 |
| WIN-N06 | SFTP per WIN-DEC3: host-key dialog, OpenSSH config and agent, writes through the job engine. | m6-network equivalent, including a staged copy onto SFTP. | P2 | XL | open | [Windows E12](../docs/legacy/xxplorer/backlog-windows.md#e12-network) · Needs WIN-DEC3 |
| WIN-N07 | Existing mounts as Network places (mapped drives, WebDAV, WinFsp/rclone, sync roots). | Each kind appears. | P2 | M | open | [Windows E12](../docs/legacy/xxplorer/backlog-windows.md#e12-network) · Needs WIN-H01 |
| WIN-N08 | Opt-in `smb:`/`nfs:`/`sftp:` URL handlers per user. | N10 equivalent. Removed on uninstall. | P2 | S | open | [Windows E12](../docs/legacy/xxplorer/backlog-windows.md#e12-network) · Needs WIN-K01 |

### Windows: archives and Extract

Aim: the same formats, with Windows' own traps refused.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| WIN-A01 | libarchive reader with wide names and code-page options. | `crates/xx-ops/tests/archives.rs` and `extract.rs` pass on Windows. | P0 | L | open | [Windows E13](../docs/legacy/xxplorer/backlog-windows.md#e13-archives-and-extract) · Needs WIN-B05 |
| WIN-A02 | Extraction safety: `..\`, `C:\`, `\\?\`, UNC, ADS, reserved names, case collisions, no reparse creation, MOTW propagation. | A hostile-archive corpus produces nothing outside staging. | P0 | M | open | [Windows E13](../docs/legacy/xxplorer/backlog-windows.md#e13-archives-and-extract) · Needs WIN-A01, WIN-P01 |
| WIN-A03 | 7z.exe and unrar.exe fallbacks. Password through stdin verified. | extract-e4-password equivalent. The password never appears in a command line. | P1 | M | open | [Windows E13](../docs/legacy/xxplorer/backlog-windows.md#e13-archives-and-extract) · Needs WIN-A01 |
| WIN-A04 | Compress on Windows (UTF-8 zip flag). | Round trip with Explorer's zip folder. | P1 | S | open | [Windows E13](../docs/legacy/xxplorer/backlog-windows.md#e13-archives-and-extract) · Needs WIN-A01 |
| WIN-A05 | Extract dialog, console, Test, split sets: end-to-end. | extract-e2..e5 equivalents. | P1 | S | open | [Windows E13](../docs/legacy/xxplorer/backlog-windows.md#e13-archives-and-extract) · Needs WIN-CI03 |

### Windows: Disk Usage

Aim: the map and `xxdu` count Windows disks correctly.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| WIN-U01 | Windows `xx_du::Fs`: batched directory info, allocated size, hard links counted once, no reparse following, online-only class. | `crates/xx-du/tests` pass. Totals reconcile with fixtures. | P1 | L | partial: old branch done on NTFS. ReFS and real cloud folders are untested | [Windows E14](../docs/legacy/xxplorer/backlog-windows.md#e14-disk-usage) · Needs WIN-P06 |
| WIN-U02 | Volume boundaries. System areas handled. Deleting OS-protected paths refused. | The `C:\Windows` delete action is disabled (test). | P1 | M | partial: old branch done in the engine and its tests | [Windows E14](../docs/legacy/xxplorer/backlog-windows.md#e14-disk-usage) · Needs WIN-U01 |
| WIN-U03 | `xxdu` on Windows over pipe IPC. ncdu JSON surrogate policy. | xxdu-standalone equivalent. Export→import is identical. | P2 | M | partial: old branch done in the VM | [Windows E14](../docs/legacy/xxplorer/backlog-windows.md#e14-disk-usage) · Needs WIN-S01, WIN-C01 |
| WIN-U04 | Clean-up classes for Windows developer trees. | Tests in `crates/xx-du/src/devclean.rs` extended. | P2 | S | partial: old branch done in the VM | [Windows E14](../docs/legacy/xxplorer/backlog-windows.md#e14-disk-usage) · Needs WIN-U01 |

### Windows: Disk Imager

Aim: follows the Flash view on Linux (IMG-I3).

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| WIN-I01 | Run the headless `xx-image` tests on Windows. | All I1 tests pass. | P1 | S | partial: old branch: all 25 tests passed in the VM | [Windows E15](../docs/legacy/xxplorer/backlog-windows.md#e15-disk-imager) · Needs WIN-B06 |
| WIN-I00 | Windows imager feasibility spike: elevated writer, volume lock and dismount, identity, and refusal to write to system disks. | Record disposable-drive safety and verification results before implementing the corresponding Windows workflow. | P3 | L | open | [Windows E15](../docs/legacy/xxplorer/backlog-windows.md#e15-disk-imager) · Needs WIN-I01 · P2 if Linux ships the matching view first |
| WIN-I02 | Port each shipped Linux imager entry point, Flash view and standalone app as applicable. | End-to-end runs on disposable drives cover target identity, removal, cancellation, write verification and safe refusal. A spike alone does not satisfy the parity gate. | P3 | XL | open | [Windows E15](../docs/legacy/xxplorer/backlog-windows.md#e15-disk-imager) · Needs WIN-I00 · P2 if Linux ships the matching view first |

### Windows: window, input and accessibility

Aim: it looks, types and reads like a Windows app.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| WIN-X01 | Chrome per WIN-DEC2: caption buttons, drag regions, Snap Layouts. | Snap flyout appears on maximize hover. Design screenshots reviewed. | P0 | M | partial: old branch has the integrated title bar with Snap. It waits for the owner's review (WIN-DEC2), so the native one is the default | [Windows E16](../docs/legacy/xxplorer/backlog-windows.md#e16-ui-chrome-dpi-input-accessibility) · Needs WIN-B07, WIN-DEC2 |
| WIN-X02 | DPI and text scaling (B13 equivalent), mixed-DPI moves. | Screenshots at 100–200%. Nothing blurry. | P1 | M | partial: old branch checked 100, 125 and 200 %. Moving between two displays is untested | [Windows E16](../docs/legacy/xxplorer/backlog-windows.md#e16-ui-chrome-dpi-input-accessibility) · Needs WIN-X01 |
| WIN-X03 | Light/dark, accent, contrast themes. | Live switching test (polish-b13 equivalent). | P1 | M | partial: old branch has contrast themes live. Live light, dark and accent switching is untested | [Windows E16](../docs/legacy/xxplorer/backlog-windows.md#e16-ui-chrome-dpi-input-accessibility) · Needs WIN-X01 |
| WIN-X04 | IME, AltGr, Alt key, XButtons, touchpad zoom, touch. | Japanese IME rename. Polish AltGr+A doesn't trigger a shortcut. | P1 | M | partial: old branch checked AltGr, thumb buttons and a tap. Japanese input and a real touchpad are left | [Windows E16](../docs/legacy/xxplorer/backlog-windows.md#e16-ui-chrome-dpi-input-accessibility) · Needs WIN-B07 |
| WIN-X05 | Keymap defaults (WIN-DEC11). Reserved Win+ combinations excluded. | Every preset applies cleanly (existing GPUI test, run on Windows). | P1 | S | partial: old branch done for the preview's own commands | [Windows E16](../docs/legacy/xxplorer/backlog-windows.md#e16-ui-chrome-dpi-input-accessibility) · Needs WIN-DEC11 |
| WIN-X06 | UIA: Narrator, NVDA, Accessibility Insights on list, tree, dialogs and menus. Keyboard-complete operation. | FastPass shows no critical failures. A scripted screen-reader walk is recorded. | P1 | L | open | [Windows E16](../docs/legacy/xxplorer/backlog-windows.md#e16-ui-chrome-dpi-input-accessibility) · Needs WIN-B07 |
| WIN-X07 | Font fallback (CJK, emoji, RTL names). | Glyph fixture screenshot. | P2 | S | open | [Windows E16](../docs/legacy/xxplorer/backlog-windows.md#e16-ui-chrome-dpi-input-accessibility) · Needs WIN-B07 |

### Windows: packaging and release

Aim: a signed installer that needs no administrator.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| WIN-K01 | Per-user installer (WIN-DEC6) with xxplorer, its thumbnailer and an AUMID shortcut. Include xxdu and the narrowly scoped elevated helper once their Windows stories are done. | Installs without UAC. The helper prompts only for format and drive tools. | P1 | L | open | [Windows E17](../docs/legacy/xxplorer/backlog-windows.md#e17-packaging-and-release) · Needs WIN-DEC6 |
| WIN-K02 | Authenticode on all binaries, timestamped, CI signing in a protected environment, SBOM. | `signtool verify /pa` passes on every artifact. | P1 | M | open | [Windows E17](../docs/legacy/xxplorer/backlog-windows.md#e17-packaging-and-release) · Needs WIN-K01 |
| WIN-K03 | Upgrade keeps data and pending journals. Uninstall removes binaries and registrations and keeps user data unless the user opts out. | T-INST-01..03. | P1 | M | open | [Windows E17](../docs/legacy/xxplorer/backlog-windows.md#e17-packaging-and-release) · Needs WIN-K01, WIN-C03 |
| WIN-K04 | Panic hook, local logs, local-only minidumps, redacted "Save diagnostics". | A forced panic writes a log. Nothing is uploaded. | P1 | S | open | [Windows E17](../docs/legacy/xxplorer/backlog-windows.md#e17-packaging-and-release) · Needs WIN-C02 |
| WIN-K05 | winget manifest. | — | P3 | S | open | [Windows E17](../docs/legacy/xxplorer/backlog-windows.md#e17-packaging-and-release) · Needs WIN-K02 |

### Windows: CI and validation

Aim: every gate has evidence.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| WIN-CI01 | Windows job: pinned image, 1.98.0-msvc, fmt/clippy/test `--locked`, cargo-deny with Windows targets. | Required check on PRs. | P0 | M | partial: old branch has the job on `windows-2025`. It has not run hosted, and isn't a required check | [Windows E18](../docs/legacy/xxplorer/backlog-windows.md#e18-ci-and-validation) · Needs WIN-B06 |
| WIN-CI02 | Filesystem matrix and failure injection on VHDX and SMB (§6.2). | The matrix runs nightly. Results archived. | P1 | L | open | [Windows E18](../docs/legacy/xxplorer/backlog-windows.md#e18-ci-and-validation) · Needs WIN-CI01 |
| WIN-CI03 | UI e2e harness: `Locations` pipe plus a pinned UIA driver, ports of `scripts/e2e`. | At least the m1/m3/m4/m5/m7 equivalents green. | P1 | L | open | [Windows E18](../docs/legacy/xxplorer/backlog-windows.md#e18-ci-and-validation) · Needs WIN-S01, WIN-X06 |
| WIN-CI04 | Clean-VM installed and signed smoke, including an upgrade from the previous gate build. | T-INST-* recorded with artifact hashes. | P1 | M | open | [Windows E18](../docs/legacy/xxplorer/backlog-windows.md#e18-ci-and-validation) · Needs WIN-K02 |
| WIN-CI05 | Benchmarks (§6.4), with a >10% regression gate. | Baselines recorded on the reference VM. | P2 | M | open | [Windows E18](../docs/legacy/xxplorer/backlog-windows.md#e18-ci-and-validation) · Needs WIN-CI01 |
| WIN-CI06 | Fuzz targets: path parser, `.lnk`, archive names, xbel/toml, argv. | 1 CPU-hour per target with no crash before GA. | P2 | M | open | [Windows E18](../docs/legacy/xxplorer/backlog-windows.md#e18-ci-and-validation) · Needs WIN-CI01 |

### Windows: what must not break

Aim: Linux and the Mac stay as they are.

| ID | Story | Done when | P | Size | Status | Detail |
|---|---|---|---|---|---|---|
| WIN-R01 | The Linux CI job stays a required check on every port PR. | Never red on main. | P0 | S | open | [Windows E19](../docs/legacy/xxplorer/backlog-windows.md#e19-non-regression) |
| WIN-R02 | Golden Linux persistence fixtures (journals, session, views, tags, frecency, DU cache) from the pre-port code. | Fixtures written by the pre-port code recover and load after the port. | P0 | M | partial: old branch has the fixtures. They should be regenerated, because this tree's formats moved on | [Windows E19](../docs/legacy/xxplorer/backlog-windows.md#e19-non-regression) |
| WIN-R03 | Owner reruns Linux e2e and the dogfood checklist at each gate (KWin, private bus). | Run log in `docs/dogfood.md`. | P0 | S | open | [Windows E19](../docs/legacy/xxplorer/backlog-windows.md#e19-non-regression) |
| WIN-R04 | Keep the Mac tests passing and update `docs/port-macos.md` when a seam changes. | Tests are green, and the checklist names the new seams. | P2 | S | open | [Windows E19](../docs/legacy/xxplorer/backlog-windows.md#e19-non-regression) · Needs WIN-B02 |

## Decisions for the owner

| Question | Default or recommendation |
|---|---|
| **Windows.** Is the port still wanted alongside the Mac, and should the old branch be ported now? (XXPLORER-N6) | The old plan's WIN-001 says yes, without holding up Linux. [docs/migration.md](../docs/migration.md) says to port it |
| **Mac decisions.** The plan calls MAC-DEC1 to MAC-DEC11 "recommendations until the owner confirms them". Are they confirmed? ([table](../docs/legacy/xxplorer/backlog-mac.md#2-decisions-to-make-first)) | Most are already built that way. MAC-DEC7 was answered by its spike: a loopback NFS server, with FSKit looked at again after MAC-P4 |
| **Developer ID.** Will the owner get one? MAC-P4, MAC-P8 and FSKit wait for it. | MAC-DEC10: Developer ID, a notarised DMG and a Homebrew cask, not the App Store |
| **Windows decisions.** WIN-DEC1 to WIN-DEC20 are all open. The first gate needs 1, 2, 5, 11, 12, 13 and 14. ([table](../docs/legacy/xxplorer/backlog-windows.md#8-decisions-to-make)) | 1: Windows 11 24H2 on x64. 2: keep our header, with Windows' buttons. 5: one pinned static libarchive. 11: Explorer's keys, dotfiles shown. 12: always ask. 13: handle-relative calls, as the old branch does. 14: settings roam, state stays local |
| **PH0b. Where do phones sit in the sidebar?** ([phones PH0b](../docs/legacy/xxplorer/phone-backlog.md#p0--decide-before-building)) | A "Phones" group after the drives, hideable like the others; phones out of reach stay hidden |
| **PLAN-Q2. Does Enter open or rename?** | Open, as in Dolphin. The Finder keys rename |
| **PLAN-Q3. Which icon style is the default?** | The design's own. "Confirm in M2 review"; no answer was found |
| **PLAN-Q1. What is the icon-only item beside Compress in the design?** | Add tag ▸. Tags ▸ is built, but the question was never closed |
| **S14. Offer a process per window?** | Probably not. If not, record why and drop it |
| **S9 and S38. May xxplorer write the Trash limits and the default app?** Both change files that other apps share. | Each needs a row in the plan's log before any code |
| **IMG-Q3. Do cards in a built-in SD reader count as removable?** | Yes by the rule on `mmc`; confirm on hardware that has one |
| **IMG-Q4. Refuse Windows ISOs, or only warn?** | Refuse |
| **IMG-Q5. Eject after writing by default?** | No, so the stick can be looked at first |
| **DU-Q2. Should `xxdu` start with a scan or a picker?** | A picker. No answer was found in the plan |
| **DU-Q4. Account exactly for Btrfs and ZFS?** | A note in v1, exact figures later |
| **EXT-Q4. Keep Extract ▸ for Office files and EPUBs?** | Yes, but below the top level |

## Done

- **Plan milestones (PLAN-M0 to PLAN-M3, PLAN-M5, PLAN-M9's port).** Browsing, views, tabs and split view, thumbnails and preview, and the native Mac app. M4, M6 and M7 are built; their last checks are in the first epic.
- **Plan items marked "later" that shipped (PLAN-M8).** The Folders tree (F7), Baloo and plocate searches, and Group by on every platform. The plan still lists Group by as later.
- **Polish (B1 to B21, B27).** Titles, tooltips, thumb buttons, rename in place, Plasma jobs, narrow headers, error bars, Trash columns, spring-loading, emblems, menus, places, Plasma's look, single click, dates, status bar, cursors, scroll memory, shortcuts sheet and the settings pane. Small leftovers of B12: no icon picker, and no "Only show when using this application".
- **Settings (S1, S2, S3, S8, S10, S12, S20, S23, S24, S26, S37, S42 to S45).** Hidden items, extensions, sorting, confirmations, startup, tabs, typing, archives, executables, thumbnails, keyboard and Disk Usage.
- **Shares (N1 to N8, N10).** SMB address forms, the share picker, favourites, sign-in, safe copies, read-only NFS, friendly names, disconnect and `smb://` links.
- **Disk Usage (DU-D0 to DU-D5; DU-Q1, DU-Q3).** The scanner, map, list, legend, actions, cache, settings and the `xxdu` app.
- **Extract (EXT-E0 to EXT-E4; EXT-Q1, EXT-Q2, EXT-Q5).** The libarchive reader, menus, dialog, console, passwords, split sets, fallbacks and settings.
- **Disk Imager (IMG-I0, IMG-I1; IMG-Q1, IMG-Q2).** The spikes and the headless engine.
- **Convert engine (CV-001, CV-003, CV-004, CV-101 to CV-109, CV-1101, CV-1103, CV-1104, CV-1202).** Jobs, tool and hardware probes, safe publishing, space checks, estimates, notices and the restored queue. CV-DEC1 to CV-DEC8 are recorded in the plan.
- **Convert entry points and dialogs (CV-201 to CV-204, CV-302 to CV-305, CV-401, CV-402, CV-404 to CV-408, CV-501 to CV-503, CV-601 to CV-604, CV-701, CV-703).** Menus, Gallery and preview buttons, ranges, encoders, rate control, audio, size, crop, filters, subtitles and metadata. CV-408 was checked with tools, not in Dragon.
- **Convert images and presets (CV-801 to CV-803, CV-805, CV-901 to CV-905, CV-1001, CV-1002, CV-1204).** Sources, live preview, naming, formats, JPEG XL, crop, colour, metadata, presets and the image e2e script.
- **macOS files (MAC-F1, F2, F4, F8 to F14, MAC-C1).** All metadata kept, APFS clones, locked files, purgeable space, protected items, aliases, translated names, versions, fast small files, exFAT, and no accidental downloads.
- **macOS look and features (MAC-A1, A3, A4, A5; MAC-Q3, Q4; MAC-X1, X4; MAC-D4).** Design boards, menus, Finder's keys, no Linux wording, kinds, media details, Spotlight and encrypted volumes. Core Storage is left out of MAC-D4, because macOS 26 can no longer make it.
- **Toolkit (WIN-003).** mkit #3 to #10 merged upstream, and the workspace pins that revision. The Windows backlog still lists it as open.

## Not planned

- **Non-goals of v1** ([plan §1.2](plan.md#12-non-goals-v1)): a file chooser portal, a clone of KIO, desktop icons and wallpaper, Flatpak as the main package, and a plugin API. Service menus are the extension point.
- **Non-goals of the three plans**: editing archives in place, making RAR files and mounting archives ([Extract](plan-extract.md#1-goal)); Windows ISOs written as installers, internal disks and multi-ISO sticks ([imager](plan-imager.md#1-goal)); finding duplicates and scanning over SFTP ([Disk Usage](plan-ncdu.md#1-goal)).
- **MAC-A13, see-through sidebar and Liquid Glass.** The [spike](spikes/mac-materials/RESULTS.md) says not now: GPUI can only blur the whole window.
- **MAC-S16, taking a photo or scan with an iPhone.** The [spike](spikes/mac-import/RESULTS.md) found that AppKit fills that menu only when it is really opened.
- **What macOS doesn't allow** ([list](../docs/legacy/xxplorer/backlog-mac.md#5-what-macos-doesnt-allow)): replacing Finder or other apps' file panels, other apps' sync badges, Finder's iPhone page, AirDrop's window inside ours, and writing `.DS_Store` positions.
- **CV-702, foreign audio scan.** It needs HandBrake, and CV-DEC2 chose FFmpeg.
- **On phones** ([list](../docs/legacy/xxplorer/phone-backlog.md#what-this-doesnt-cover)): AirDrop from Linux, media sync, phone management, Continuity and the EU-only features.
- **On shares** ([list](../docs/legacy/xxplorer/share-backlog.md#what-this-doesnt-cover)): AFP, FTP, WebDAV and VNC addresses on Linux, sharing local folders, and editing `/etc/fstab`. MAC-N6 asks for WebDAV and AFP on the Mac only.
