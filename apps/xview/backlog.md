# xview backlog: a Finder for Linux

**Goal** — Make xview the app a Mac user would reach for as Finder on Linux: browse folders,
look at anything, and organize files in one window. Today xview is closer to macOS Preview. It
opens the files it is given and has no folder view.

Written 2026-12-30 at the owner's request. Nothing here is built. [plan.md](plan.md) keeps the
viewer's stories (XVW-01 to XVW-25) and its [release checklist](plan.md#release-checklist), which
is still open. This file continues the numbering from XVW-26.

## Overlap with xxplorer

[xxplorer](../../xxplorer/) in this repository is already a Finder-style file manager for Linux.
Its code has most of what this backlog asks for: list, icon, column and gallery views, tabs,
places, tags, search, saved searches, Quick Look, undo, Trash, drives, network shares, and a set of
Finder keys. What it has left is mostly checks on real hardware ([its backlog](../../xxplorer/backlog.md)).

A Finder built into xview therefore repeats a product the suite has. These are the ways to do it:

| Option | What it means | Cost |
|---|---|---|
| **A. xview browses, on xxplorer's engines** (assumed below) | xview gets its own smaller window and views. Listing, file operations, search, drives and thumbnails come from xxplorer's headless crates. | The views, menus and dialogs are written again. Two file managers to maintain. |
| **B. Share the views too** | Move xxplorer's views into a crate that both apps use. | Least repeated code in the end, but a large refactor first: `xx-ui` is about 100,000 lines and its views are methods of one `Shell` type. |
| **C. Put the viewer into xxplorer** | xxplorer stays the only file manager and gets xview's reader as a tab or window. | Least work. xview itself does not become Finder. |

The stories assume **A**, because the request was for xview to become the app. If the aim is only a
Finder on Linux, C gets there soonest. **XVW-26 settles this before other work starts.**

### What to reuse

| Need | Use | Note |
|---|---|---|
| Listing, sorting, grouping, view settings, tags, history | [`xx-core`](../../xxplorer/crates/xx-core/) | Several stores default to folders named `xxplorer`. See XVW-28 |
| Live updates | [`xx-watch`](../../xxplorer/crates/xx-watch/) | |
| Copy, move, rename, Trash, undo, archives | [`xx-ops`](../../xxplorer/crates/xx-ops/) | Never write a second copy engine |
| Default apps, icons, places, recent files | [`xx-desktop`](../../xxplorer/crates/xx-desktop/) | |
| Drives, clipboard, network, D-Bus | [`xx-sys`](../../xxplorer/crates/xx-sys/) | |
| Thumbnails and details | [`xx-thumb`](../../xxplorer/crates/xx-thumb/), [`xx-meta`](../../xxplorer/crates/xx-meta/) | |
| Search | [`xx-search`](../../xxplorer/crates/xx-search/) | |
| Previews xview lacks, such as tables, data files and 3D models | [`xx-preview`](../../xxplorer/crates/xx-preview/) | |
| Theme, fonts, window edges | [`blackbird`](../../crates/gui/blackbird/) | xview uses it already |

The crates in the table have no window code. xview must not depend on `xx-ui` under option A.

## How to read it

- **P0** is needed before anyone browses with it, **P1** is needed for daily use as Finder,
  **P2** makes it feel finished, and **P3** is nice to have.
- **Size** is a rough guess: S is up to a day, M a few days, L a week or more.
- **From** says where the behavior comes from: `reuse` has an engine in xxplorer and needs a view here,
  `xview` extends the viewer, and `new` was not found in either app.
- Every row is open. Mark a row ✅ when its checks pass, and say on which desktop.

## Next

1. **XVW-26 to XVW-29**: the decision, the groundwork and one window that can hold a folder.
2. **XVW-30, 31, 34, 35, 36 and 39**: a read-only browser with a sidebar, settled keys, list and icon views, and Quick Look.
3. **XVW-43 to XVW-47, with XVW-64**: changing files and the tests for it, once browsing is solid.
4. **XVW-32, 48, 51, 54, 55 and 56**: columns, Get Info, search, tags, drives and desktop registration. After these it can stand in
   for Finder each day.

## F1 — Groundwork

| ID | P | Size | From | Story | Done when |
|---|---|---|---|---|---|
| XVW-26 | P0 | S | new | As the owner, I know why xview and xxplorer both exist. | Option A, B or C is chosen and recorded in the suite's [decision log](../../plan.md#9-decision-log), with who each app is for. `plan.md` here gets the new goal: it now says that viewing leaves files untouched and that neither app uses the other's UI. |
| XVW-27 | P0 | M | reuse | As a developer, I can use xxplorer's engines from xview. | xview builds on the crates above without `xx-ui`. CI tests xview when one of them changes. Start time and binary size are recorded before and after. |
| XVW-28 | P0 | M | reuse | As a user of both apps, neither damages the other's state. | Tags, places, Trash, thumbnails and recent files are shared, as other Linux apps share them. Settings, window state, view settings and the operation journal are xview's own. A test runs both apps at once, and neither resumes or undoes the other's job. |
| XVW-29 | P0 | L | xview | As a user, I can open a folder in the xview window. | `xview -- FOLDER` and Open show a folder, and files open as they do now. Back returns from a file to its folder with the same selection and scroll position. A slow or failed folder can be cancelled or retried. Unsaved PDF changes still ask first. |

## F2 — Window and navigation

| ID | P | Size | From | Story | Done when |
|---|---|---|---|---|---|
| XVW-30 | P0 | M | reuse | As a user, I can move around my folders. | Back, Forward, Enclosing Folder and Go to Folder work with mouse and keyboard. Each folder keeps its place. A path bar shows where I am, and its folders can be clicked. |
| XVW-31 | P0 | M | reuse | As a user, I have a sidebar of places. | Favorites, Locations and Tags sections. Folders can be dragged in, ordered and removed. Places match the desktop's own list. The viewer's Files and Pages lists still have a home. |
| XVW-32 | P1 | L | reuse | As a Finder user, I can browse in columns. | Each folder opens a column to the right, and a selected file shows its preview and details in the last one. Arrow keys move across columns. Column widths can be dragged. |
| XVW-33 | P1 | M | reuse | As a user, I can use tabs and several windows. | New Tab, New Window, close, reorder and reopen a closed tab. A folder or a document can be in a tab. A second launch uses the running app. Windows and tabs can come back at the next start. |
| XVW-34 | P0 | M | new | As a Finder user, my keys do what I expect. | One table settles the clashes with the viewer's keys: Alt+Left and Ctrl+W act on files today, Space pauses an animation, and the arrows pan. Enter renames and Ctrl+Down opens in the Finder set. A second set follows Linux habits. All keys are listed in the app. |

## F3 — Views

| ID | P | Size | From | Story | Done when |
|---|---|---|---|---|---|
| XVW-35 | P0 | L | reuse | As a user, I can see a folder as a list. | Name, date, size and kind columns can be shown, sorted, resized and ordered. Folders expand in place. A folder of 100,000 items scrolls smoothly, with the time recorded. |
| XVW-36 | P0 | L | reuse | As a user, I can see a folder as icons. | Thumbnails load for what is on screen. Icon size, spacing and label position can change. Rubber-band selection, Shift, Ctrl and typing a name select items. |
| XVW-37 | P1 | M | xview | As a photographer, I can use Gallery view. | A strip of thumbnails sits below a large preview drawn by xview's own viewer, with zoom, PDF pages and animation. Details show beside it. |
| XVW-38 | P1 | M | reuse | As a user, each folder remembers how I like it. | View, sort, grouping and icon size are kept per folder, with Use as Defaults. Grouping by kind, date, size and tag works in every view that has it in Finder. Hidden files can be shown. |

## F4 — Looking at files

This is where xview can be better than a plain file manager, because the full reader is in the same app.

| ID | P | Size | From | Story | Done when |
|---|---|---|---|---|---|
| XVW-39 | P0 | M | xview | As a user, I can press Space to look at a file. | The Quick Look panel uses the viewer for every format it reads. The arrows move to the next item while it is open. Space or Esc closes it. Several items show as a grid. |
| XVW-40 | P1 | M | reuse | As a user, I can keep a preview pane open. | It shows the selected item, its details and tags, and suitable actions. It works in every view and can be hidden. |
| XVW-41 | P1 | L | reuse | As a user, I can preview the other files I have. | Text and code, audio, video, archives, tables and fonts. Unknown files show an icon and details. Parsing stays in limited workers as in XVW-18, and nothing in a file runs. |
| XVW-42 | P2 | M | xview | As a user, I can do quick actions on a selection. | Rotate images, make a PDF from images and PDFs, and mark up a copy without opening each file. The result is a new file, or can be undone. |

## F5 — Changing files

The rules for `xx-ops` apply: no overwriting without asking, staged writes, and recovery after a crash.

| ID | P | Size | From | Story | Done when |
|---|---|---|---|---|---|
| XVW-43 | P0 | L | reuse | As a user, I can copy, move and duplicate files safely. | Copy, paste, move the copied items here, and Duplicate. A name clash offers Keep Both, Replace, Skip and Merge. Progress can be paused and cancelled. Killing xview during a copy leaves no partial file under the real name, and the job can go on. |
| XVW-44 | P0 | M | reuse | As a user, I can make folders and rename things. | New Folder, New Folder with Selection, rename in place with the name but not the extension selected, and batch rename with a preview. |
| XVW-45 | P0 | M | reuse | As a user, I can use the Trash and undo mistakes. | Move to Trash, Put Back, Empty Trash and Delete Immediately with a question. Undo and Redo cover copy, move, rename, new folder and Trash. |
| XVW-46 | P0 | L | reuse | As a user, I can drag files. | Dragging works within a window, between windows, and to and from other Wayland and X11 apps. The pointer says copy, move or link. Folders open when I hover over them during a drag. |
| XVW-47 | P0 | M | reuse | As a user, I can right-click and use menus. | Item and folder menus follow Finder's order. Open With lists apps and can change the default. xview does not take over any file type by itself. |
| XVW-48 | P1 | M | reuse | As a user, I can use Get Info. | Kind, size, dates, tags, comments, permissions and Open With for one item or several. Folder sizes are counted in the background. |
| XVW-49 | P1 | M | reuse | As a user, I can compress and open archives. | Compress makes a ZIP next to the items, and opening an archive extracts it beside itself. Passwords, unsafe paths and archive bombs are handled by the existing engine. |
| XVW-50 | P2 | S | reuse | As a user, I can make links. | Make Alias makes a symbolic link, and Show Original goes to its target. A broken link says so. |

## F6 — Finding files

| ID | P | Size | From | Story | Done when |
|---|---|---|---|---|---|
| XVW-51 | P1 | L | reuse | As a user, I can search by name and content. | Search this folder or everywhere, narrow by kind, date, size and tag, and stop at any time. Results open, preview and show their folder. |
| XVW-52 | P2 | M | reuse | As a user, I can save a search as a Smart Folder. | It sits in the sidebar, updates itself and can be edited. |
| XVW-53 | P2 | S | reuse | As a user, I can see recent files. | Recents lists files that this app and others opened, and can be cleared or switched off. |
| XVW-54 | P1 | M | reuse | As a user, I can tag files with colors. | Tags can be set from the menu, Get Info and by dropping on the sidebar. Dolphin shows the same tags. Clicking a tag lists its files. |

## F7 — Drives, network and desktop

| ID | P | Size | From | Story | Done when |
|---|---|---|---|---|---|
| XVW-55 | P1 | M | reuse | As a user, I can use USB drives. | Drives appear when plugged in, and can be mounted, unlocked and ejected. A busy drive says what to do. Checked with a real stick. |
| XVW-56 | P1 | S | xview | As a Linux user, I can make xview my file manager. | It can open folders and answer Show in Folder from other apps, only after I choose it. Its own Show in Folder then opens a tab. Installing it does not replace xxplorer or Dolphin. |
| XVW-57 | P2 | L | reuse | As a user, I can connect to a server. | SMB and SFTP addresses, saved servers, and passwords in the desktop's keyring. A lost server never freezes the window. |
| XVW-58 | P2 | S | reuse | As a user, I can see space and counts. | A status bar shows the item count, the selection and free space. |
| XVW-59 | P3 | M | reuse | As a user, I can share a file. | Share offers email and nearby devices that the desktop supports, and nothing is sent without a clear choice. AirDrop is not possible on Linux. |

## F8 — What xxplorer lacks

A search of xxplorer's code on 2026-12-30 found no sign of the first two. Search again before building.

| ID | P | Size | From | Story | Done when |
|---|---|---|---|---|---|
| XVW-60 | P2 | L | new | As a Finder user, I can place icons where I like. | Icon view has free placement, snap to grid and Clean Up. Positions survive a restart, new files and another window size. |
| XVW-61 | P3 | L | new | As a Finder user, I can have files on the desktop in stacks. | Needs a decision first: Plasma draws its own desktop, and xxplorer's plan rules this out. |
| XVW-62 | P1 | L | xview | As a user, browsing and reading are one motion. | Opening a photo or document from a folder shows it at once in the same window, with the folder's other files as the next and previous items in the folder's order. Closing returns to the folder. |

## F9 — Quality and release

| ID | P | Size | From | Story | Done when |
|---|---|---|---|---|---|
| XVW-63 | P1 | L | new | As a keyboard or screen reader user, I can do everything. | Every view, menu and dialog works from the keyboard with visible focus. Orca reads names, selection and progress. Light, dark and scaled displays are checked. |
| XVW-64 | P0 | M | new | As a user, I can trust it with my files. | End-to-end tests cover F5 on a private desktop with faults: full disk, no permission, a drive removed, and a killed app. The owner uses it for a week on test folders before it becomes a default. |
| XVW-65 | P1 | S | xview | As a user, I can install it and learn it. | The installer, README, icon and app description say what it is now. The folder type is offered but not made the default. A page in `docs/llm/` is added if the command line grows. |

## Not planned

- iCloud Drive, AirDrop and Handoff, which need Apple's systems.
- A second engine for copying, archives, thumbnails or search. Fix the shared one.
- xxplorer's extras that Finder does not have: split view, the terminal, Disk Usage, the Disk
  Imager, Convert and the download manager. xview can open xxplorer for those.

## Questions for the owner

| Question | Recommendation |
|---|---|
| Is option A right, or is xxplorer the Finder and xview its reader (option C)? | C if a good Finder on Linux is the aim, since xxplorer is nearly there. A if xview should be a simpler app of its own |
| Which desktop comes first? | KDE Plasma on Wayland, as for the viewer and xxplorer |
| Finder's keys or Linux keys at first start? | Finder's keys, with Linux keys one click away |
| Should the v1 viewer release (XVW-20) come first? | Yes. It is close, and it gives the browser a tested reader |
