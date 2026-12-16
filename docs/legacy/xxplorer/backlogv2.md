# Backlog v2: what Explorer, Finder and Dolphin still do better

The earlier backlogs are nearly finished:
- polish B1–B21 and B27 are done;
- share P1 is done;
- My Computer, Gallery, Send to, media columns, search backends, the doctor, richer previews and
  developer clean-up are built (`plan.md` §11).

This backlog is the next gap analysis. It lists what Windows Explorer, macOS Finder and Dolphin
do that xxplorer still doesn't. It covers only gaps that no other document schedules. Items
already planned elsewhere are listed at the end and are not repeated.

"Today" was checked against the code on 2026-12-06 (`c53afb2` plus the working tree: search
backends, permissions doctor, share P1). Each item says which apps have the feature, what
xxplorer does now, and when the item is done.

**Priorities** (the same as `docs/polish-backlog.md`)
- **P1:** you notice the gap every day, or it costs little and all three apps have it. Fold into
  M8.
- **P2:** what makes it feel finished. M8, or soon after 1.0.
- **P3:** nice to have after 1.0.

**Ground rules** (from `AGENTS.md` and the other backlogs)
- Logic goes into headless crates and is tested there; only `xx-ui` and `xxplorer` touch GPUI and
  mkit.
- Writes go through `xx-ops` jobs: undoable where that makes sense, with fault-injection tests,
  and refused on read-only shares (`xx_core::shares::refuse_writes`).
- Filenames are bytes, and there are no hard-coded colours.
- Nothing needs root by default. Anything privileged waits for M8's polkit admin mode.
- Prefer what Plasma already provides (D-Bus services, KIO service menus, udisks2) over
  re-implementing it.

---

## P1 — everyday gaps

**V1 · The path bar takes drops and can be dragged.**
- **Explorer, Finder and Dolphin:**
  - You can drop files on any crumb of the path to move or copy them there. A held drag springs
    the crumb open.
  - You can drag the current folder out of the bar: Finder's proxy icon, Explorer's address-bar
    icon, Dolphin's crumbs.
- **Today:** crumbs only navigate. They neither take drops nor start a drag (`render_breadcrumb`
  in `shell/mod.rs`). Spring-loading (B9) applies only to items in the view and the sidebar.
- **Done when:**
  - a file dropped on a crumb moves or copies there with the usual modifier rules;
  - hovering a crumb during a drag springs it open after the B9 delay;
  - dragging a crumb (or the header's folder icon) drags that folder to other apps and to the
    sidebar;
  - the empty strip kept for moving the window (`header_fit::DRAG`) still moves the window.

**V2 · Copy to ▸ and Move to ▸.**
- **Explorer:** Move to and Copy to in the ribbon and command bar, with recent destinations and
  "Choose location…".
- **Dolphin:** Copy To ▸ and Move To ▸ in the context menu, listing Home, recent places and
  Browse….
- **Finder:** has no menu for this; ⌥-drag and paste cover it.
- **Today:** F5 and F6 copy and move only to the other pane of a split view. Send to covers fixed
  destinations, and copies only.
- **Done when:**
  - the context menu has Copy to ▸ and Move to ▸;
  - each lists the other pane (if split), Home, pinned places, the last five destinations and
    Choose folder…;
  - the result is an ordinary undoable job;
  - destinations on read-only shares are left out.

**V3 · New Folder with Selection.**
- **Finder:** ⌃⌘N moves the selected items into a new folder and starts renaming it.
- **Dolphin:** has a "Create folder from selection" service menu.
- **Today:** you have to create a folder, then cut and paste.
- **Done when:**
  - a context-menu item (and Ctrl+Alt+N in the Finder keymap) creates "New Folder" (or "New
    Folder 2"…) next to the selection;
  - it moves the selection in as one job, which a single undo reverses;
  - the new folder opens in rename-in-place (B4).

**V4 · Show Original and Open File Location everywhere.**
- **Finder:** ⌘R on an alias or symlink selects its target in a new window.
- **Explorer:** "Open file location" on shortcuts, search results and recent files.
- **Dolphin:** "Open Path" on search and recent results.
- **Today:**
  - only My Computer's recent files have "Open file location";
  - a symlink to a file can't take you to its target;
  - search results, Recents and Tags views have no way to open the folder they're in.
- **Done when:**
  - every result list (search, Recents, tag views, saved searches, Gallery) has Open File
    Location (Ctrl+Alt+R), which opens the parent folder with the item selected;
  - symlinks have Show Original. A broken link says so, and offers to remove or repoint it
    (the repoint is undoable).

**V5 · Duplicate a tab, and move tabs between windows.**
- **Explorer (Windows 11):** Duplicate tab; drag a tab out to a new window, or into another
  window.
- **Dolphin:** Detach Tab.
- **Finder:** Move Tab to New Window, Merge All Windows, and Show All Tabs.
- **Today:** tabs open, close, reorder and restore within one window. There is no duplicate,
  detach or merge (research.md Part 1 lists this as not built).
- **Done when:**
  - the tab menu has Duplicate tab, Move to new window and Merge all windows;
  - dragging a tab out of the strip opens a new window, carrying its history, view and
    selection;
  - dropping a tab on another window's strip moves it there;
  - the `Locations` D-Bus call reflects the change, and an e2e script covers detach and merge.

---

## P2 — what makes it feel finished

**V6 · Quick Look that does more.**
- **Finder:** Quick Look shows an index sheet (a grid) when several items are selected, a
  fullscreen slideshow, and rotate, markup, trim and "Open with <app>" buttons. Video and audio
  play inline.
- **Explorer:** has Rotate left and right in the context menu for images.
- **Today:** Quick Look shows one item; the arrow keys move the selection. There is no grid, no
  slideshow, no rotate, and no Open with button. Audio and video show a thumbnail and
  `ffprobe` details; nothing plays.
- **Done when:**
  - with several items selected, Space shows them as a grid, and Enter on one zooms in;
  - F (or the button) goes fullscreen, with a slideshow on Space while fullscreen;
  - images get Rotate left and right, saved losslessly for JPEG where possible (EXIF
    orientation), as an undoable job;
  - an "Open with <default app>" button sits in the title bar;
  - audio and video play inline through the system's GStreamer, with no new bundled codecs. If
    GStreamer isn't installed, the thumbnail and details stay.
  - Crop and trim are left to research.md idea 20 (Quick actions).

**V7 · Gallery view for a folder.**
- **Finder:** Gallery view (⌘4) shows one large preview, a filmstrip underneath, and a metadata
  sidebar with Rotate, Markup and More actions.
- **Today:** built 2026-12-05 and restored 2026-12-14 (Ctrl+4, and a button in the view switcher),
  with the strip down the right side instead of below, as the owner asked. The details pane and its
  actions aren't there. The Gallery page is something else: a timeline of the picture folders.
- **Done when:**
  - a fourth view mode (Ctrl+4 in the Finder keymap) shows the selection large, with a
    thumbnail strip below and the preview pane's details on the right;
  - the strip uses the thumbnail cache and keeps up with arrow keys and the wheel;
  - per-folder view properties (S15) remember the mode.

**V8 · Custom folder icons and colours.**
- **Finder:** paste an icon in Get Info; colour tags.
- **Explorer:** Customize ▸ Change icon and Folder picture.
- **Dolphin:** the Folder Color service menu, and `Icon=` in `.directory`.
- **Today:** folders always use the theme's folder icon (research.md Part 1 lists this as not
  built).
- **Done when:**
  - Properties ▸ General can set an icon (from the theme or an image file) or a colour, and can
    reset it;
  - the choice is read and written in Dolphin's format (`.directory` `[Desktop Entry] Icon=`),
    so Dolphin and xxplorer agree;
  - nothing is written on read-only shares;
  - icon, list, column and tree views and the sidebar show it;
  - a theme's colour folder icons (`folder-red`…) are used when present, and a tinted folder is
    drawn when they aren't.

**V9 · Mount disk images.**
- **Explorer:** double-click an ISO or VHD to mount it, and Eject it.
- **Finder:** double-click a .dmg.
- **Dolphin:** the "Mount" service menu.
- **Today:** `xx-image` writes images to drives (the imager). An ISO opens in the archive browser
  or the default app. Nothing mounts it.
- **Done when:**
  - Mount on `.iso` and `.img` files sets up a read-only loop device through udisks2
    (`Manager.LoopSetup`, which an active session may do without root) and mounts it;
  - the image appears under Devices with Eject, and opens;
  - Eject unmounts it and removes the loop device;
  - errors use the doctor's words;
  - Double-click stays as configured (archive browser or app); Mount is the context-menu item.

**V10 · Edit metadata in place.**
- **Explorer:** the Details pane and Properties ▸ Details edit Title, Authors, Tags, Rating,
  Comments, Date taken and the music tags.
- **Finder:** the preview pane adds tags and edits a file's comments.
- **Dolphin:** the Information panel edits rating, tags and comment.
- **Today:**
  - tags are edited (M7);
  - M8 schedules comments and ratings (`user.xdg.comment`, `user.baloo.rating`);
  - the media columns (2026-12-03) are read-only (research.md Part 1, "Editable details").
- **Done when:**
  - the preview pane and Properties edit Title, Artist, Album, Track and Year for audio (ID3,
    Vorbis comments, MP4 atoms), and Date taken for JPEG, PNG and HEIC (EXIF);
  - the same fields can be edited across a multi-selection;
  - writes are jobs: atomic replace, keep mtime unless asked, undoable from a sidecar copy of
    the old tag block;
  - fault-injection tests cover a failure halfway through a batch.
  - Comments and ratings stay M8; this item adds media and EXIF fields on the same pane.

**V11 · Column header filters.**
- **Explorer:** each Details column header has a drop-down that filters by value: date buckets
  (Today, Last week…), size buckets, types, authors.
- **Today:** filter-as-you-type matches names only. Search has type, date and size filters, but
  not in a plain folder view (research.md Part 1, not built).
- **Done when:**
  - hovering a Details header shows a ▾;
  - its menu lists the buckets or values present in this folder, with counts, as check boxes;
  - the filters combine, show as a removable chip in the status bar, and survive a refresh but
    not navigation;
  - bucketing is headless and tested in `xx-core`.

**V12 · Search tokens.**
- **Explorer:** `kind:picture datemodified:this week size:>1GB`.
- **Finder:** typing "kind:pdf" or choosing a suggestion turns it into a token chip.
- **Dolphin:** the search bar's filter chips (type, date, rating, tags).
- **Today:** search has filters as controls, but the text box takes names (and content with
  Baloo) only (research.md Part 1, "Query language").
- **Done when:**
  - the search box parses `kind:`, `type:` (extension), `size:` (`>`, `<`, ranges, and words such
    as `large`), `modified:` (`today`, `this week`, dates), `tag:` and `in:`;
  - each parsed term becomes a chip that maps onto the existing filter controls, with
    completions as you type;
  - saved searches store the parsed form;
  - the parser lives in `xx-search` with unit tests, and a term it doesn't recognise is searched
    as text, never dropped silently.

**V13 · "Search for" places.**
- **Dolphin:** Places has Search For: Documents, Images, Audio, Videos, and Recent: Modified
  Today and Yesterday.
- **Finder:** has smart sidebar entries.
- **Today:** saved searches (M7) can do this, but none ship by default, and Recents is files
  opened, not files changed.
- **Done when:**
  - a fresh profile has an optional sidebar group with Documents, Images, Audio, Videos and
    Modified today, built as ordinary saved searches over Home (indexed when Baloo or plocate is
    there, and a walk otherwise);
  - the group can be hidden (S32) and each entry removed;
  - Dolphin's import (S39) maps its entries onto these.

**V14 · Conflict compare.**
- **Explorer:** with many conflicts, it shows two columns of files (thumbnails, sizes, dates).
  You tick which to keep on each side, or both.
- **Finder:** offers Keep Both, Stop, Replace and Apply to all.
- **Today:** the conflict dialog (M4) goes one file at a time with Apply to all (research.md
  Part 1, not built).
- **Done when:**
  - with three or more conflicts, the dialog offers Compare…;
  - Compare lists the pairs side by side with thumbnails, size and date, marking the newer and
    the larger;
  - check boxes pick source, destination or both (both renames the incoming file);
  - the result feeds the job's existing per-item decisions, with no new write path, and
    `xx-ops` tests cover mixed decisions.

**V15 · Redo.**
- **Explorer:** Ctrl+Y.
- **Finder:** ⇧⌘Z.
- **Dolphin:** has Undo only.
- **Today:** Ctrl+Z undoes rename, move, copy, trash and new folder (M4). There is no redo.
- **Done when:**
  - Ctrl+Shift+Z (and Ctrl+Y in the Windows keymap) re-applies the last undone operation, if
    nothing it touches has changed since;
  - otherwise it explains what changed and does nothing;
  - the redo stack clears on any new operation;
  - tests cover redo after an external change.
  - Research.md idea 3 (Operation timeline) can show both stacks later.

**V16 · Set as wallpaper, and Print.**
- **Explorer:** Set as desktop background, and Print, in the context menu.
- **Finder:** has the Set Desktop Picture quick action, and Print.
- **Dolphin:** has "Set as Wallpaper" through Plasma's service menu.
- **Today:** neither. Service menus show if Plasma installs them, but there is nothing built in.
- **Done when:**
  - images have Set as wallpaper, using Plasma's `plasma-apply-wallpaperimage` and hidden
    outside Plasma, unless an installed service menu already provides it (no duplicate rows);
  - PDFs, images and plain text have Print…, which hands the file to the desktop's print dialog
    (xdg-desktop-portal Print) and never talks to CUPS directly.

**V17 · Screen readers.**
- **Explorer, Finder and Dolphin:** all work with their platform's screen reader (Narrator,
  VoiceOver, Orca), with item names, roles, selection and progress announced.
- **Today:**
  - aria labels exist on some controls, and M8 plans a light and high-contrast audit;
  - nothing reaches AT-SPI, because GPUI has no accessibility tree on Linux yet.
- **Done when:**
  - a spike (`spikes/a11y/`) records what GPUI (or an AccessKit bridge) can expose on Wayland;
  - if feasible: the view, sidebar, path bar, dialogs and job cards expose names, roles, states
    and selection to Orca, and an e2e check reads the tree over AT-SPI;
  - if not: the blocker goes to plan §10 with what would unblock it.

---

## P3 — after 1.0

**V18 · Libraries.**
- **Explorer:** virtual folders that merge several locations (Music = ~/Music + /data/Music).
- **Today:** nothing merges folders. Saved searches come close for queries, not for browsing.
- **Done when:**
  - a library is a named list of folders, shown in the sidebar and browsed as one merged view;
  - the view has a Location column, and a new item goes to the library's default folder;
  - libraries are stored next to saved searches.
  - research.md idea 11 (Smart folders) shares the "virtual folder" view.

**V19 · Sync-client overlay icons.**
- **Explorer:** OneDrive states (cloud only, available offline, syncing), with Free up space and
  Always keep.
- **Finder:** File Provider badges.
- **Dolphin:** overlay plugins, which Nextcloud and ownCloud ship.
- **Today:** no emblems except tags (B24, git emblems, is planned separately).
- **Done when:**
  - Nextcloud and ownCloud clients are asked over their socket API (the one their Dolphin
    plugins use) for each visible file's state, off the UI thread;
  - states show as emblems, and the clients' own menu items (Share, Copy link) appear under
    the client's name;
  - nothing is shown when no client is running.

**V20 · ACL editing.**
- **Explorer:** the Security tab.
- **Dolphin:** Permissions ▸ Advanced (KACL).
- **Finder:** Sharing & Permissions lists named users and groups.
- **Today:** Properties edits mode bits, owner and group. The permissions doctor reads ACLs to
  explain a refusal, but nothing edits them.
- **Done when:**
  - Properties ▸ Permissions ▸ Advanced lists and edits named-user and named-group entries,
    the mask, and default ACLs on folders (`system.posix_acl_*` through an `xx-ops` job,
    recursive optional, undoable);
  - file systems without ACLs show the tab disabled, with the reason.

**V21 · Optimise a folder for…**
- **Explorer:** a folder is General, Documents, Pictures, Music or Videos, and each sets its
  columns, sort and view.
- **Today:** per-folder view properties exist (S15), but there are no presets, and no detection.
- **Done when:**
  - a Folder type control in View options applies preset columns, sort and view (Pictures:
    icons, Date taken; Music: details, Artist, Album, Track; Videos: Length);
  - new folders that are mostly one kind get the matching preset, if S16 allows.

**V22 · Transfer details.**
- **Explorer:** the copy dialog's More details shows a live speed graph, the current item and the
  items left.
- **Today:** job cards show progress, speed and time left (M4). There is no history graph.
- **Done when:** a job card expands to a speed sparkline over the job's life (drawn in theme
  colours), with the current file and the counts of items and bytes left.

**V23 · AutoPlay for new media.**
- **Explorer:** inserting a drive asks what to do (Import photos, Open folder, Nothing) and
  remembers the choice.
- **Today:** new drives appear in the sidebar, and Plasma's device notifier offers actions.
- **Done when:**
  - an opt-in setting makes xxplorer offer Open, Import photos (research.md idea 19) or Nothing
    for a new removable drive, remembered per drive;
  - it stays silent when Plasma's notifier already handled the drive.

---

## Already planned elsewhere (not repeated above)

- **plan §5 and M8:** expandable folders in Details; group by (Finder's Stacks); select by
  pattern; embedded terminal (F4); polkit admin mode; comments and ratings; the light and
  high-contrast audit.
- **Settings backlog:** folder sizes in lists (S4); hidden items and extensions (S1, S2);
  per-folder view options and Finder's ⌘J panel (S15–S18); check boxes and selection mode (S25);
  density and compact mode (S31); sidebar sections (S32); thumbnails on shares (S26).
- **Polish backlog:** Share ▸ (B22); network discovery (B23); git emblems (B24); Activities
  (B25); motion (B26).
- **Share backlog:** Kerberos (N11); share Properties (N12); network browser (N13); Connect As…
  (N14); mount at login, Explorer's "Map network drive" (N15).
- **Phone backlog:** AirDrop-style send and receive (PH11, and research.md idea 18); iPhone and
  Android import (PH4, PH12); iCloud Drive (PH16).
- **Research.md ideas:**
  - Previous Versions as Time travel (1);
  - Undo history as Operation timeline (3);
  - duplicates (7);
  - Smart folders (11);
  - Finder's Rename items as Rename studio (13);
  - Shelf (14);
  - compare and sync two folders (16);
  - Finder's Quick Actions as Quick actions (20; crop, trim, convert);
  - Paste as a file (23);
  - Remove properties as Strip personal data (27);
  - Vaults (28);
  - secure erase (30).
- **Already built:** command palette and frecency jump (ideas 24 and 25); saved searches; the
  archive browser; Properties for several items; spring-loaded folders (B9).

## Order of work

1. **V1, V2, V3, V4.** Each is small, and all reuse existing jobs and views. V1 and V2 need an
   e2e drag check on labwc.
2. **V5.** This needs the window and session model to hand a tab between windows. Do it before
   anything else touches `workspace.rs`.
3. **V15, then V14.** Both are in the `xx-ops` decision path, so they share test fixtures.
4. **V6, then V7.** V7 reuses V6's large-preview and strip code.
5. **V8, V9, V16.** Each is independent and Plasma-facing; check them on KWin.
6. **V11, V12, V13.** These are search and filter work in `xx-search` and `xx-core`.
7. **V10.** This adds tag-writing crates: check licences and pin them.
8. **V17.** Start the spike early, because its answer may block the rest of it.
9. P3, as wanted.
