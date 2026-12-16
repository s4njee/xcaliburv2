# Polish backlog — feel as finished as Dolphin

The §5 parity checklist in `plan.md` asks whether a feature *exists*. This backlog covers the
small behaviours that make Dolphin feel finished. It lists only gaps that are not already rows
in §5. Items §5 already schedules (folders tree, group-by, expandable rows, select by pattern,
embedded terminal, polkit, Baloo, ratings) stay there.

"Today" was checked against the code on 2026-11-30 (`0c86701` plus the app-icon change).
Each item says what Dolphin does, what xxplorer does now, and when the item is done.

**Priorities**
- **P1** — noticed every day. Finish these before M7's "switch the default" step.
- **P2** — what makes it feel finished. Fold into M7/M8.
- **P3** — nice to have after 1.0.

**How to verify:** use a private headless labwc with `spikes/dnd/virtual-keyboard.c` and
`spikes/dnd/virtual-pointer.c` (see `scripts/e2e/m5-preview-tour.sh`). Follow up with a short,
owner-approved run on KWin for anything Plasma-specific.

## P1 — daily friction

**B1 · Window title follows the folder.** — **Done 2026-11-30.**
- Dolphin: shows "Downloads — Dolphin" in the taskbar, Alt+Tab and the window list.
- Today: every window is titled "Files" (`crates/xx-ui/src/lib.rs` `window_options`). The tab
  title exists but is never pushed to the window.
- Done when: the title is "‹folder› — xxplorer" and updates on navigation, tab switch and
  split-pane focus.

**B2 · Tooltips.** — **Done 2026-11-30.** Needs mkit `tooltip-stable-id` (below) pinned before it shows in a normal build.
- Dolphin: every icon-only control has a tooltip with its shortcut, e.g. "Hide sidebar (F9)" as in
  `design/Main.dc.html`.
- Today: there are no tooltips anywhere; controls only carry `aria_label`.
- Done when: every icon-only control shows a tooltip with its label and shortcut after the
  platform hover delay, styled from mkit tokens. If mkit lacks a tooltip component, add one
  upstream.

**B3 · Mouse back/forward buttons.** — **Done 2026-11-30.**
- Dolphin: thumb buttons 8 and 9 go back and forward.
- Today: not handled.
- Done when: `MouseButton::Navigate` goes back/forward in the pane under the pointer, on all
  three views and the empty area.

**B4 · Rename in place.** — **Done 2026-11-30**, checked by `scripts/e2e/polish-b4-rename.sh`.
Needs mkit `text-field-editing-keys` (Backspace/Delete/Home/End and `select_utf16`) pinned
before it builds without the local `[patch]`.
- Dolphin:
  - F2 edits the name inside the view, with the extension left unselected.
  - Enter commits and Escape cancels.
  - Tab and Shift+Tab move the edit to the next or previous item.
- Today: rename is a dialog (`shell/mutations.rs` `Intent::Rename`).
- Done when:
  - Renaming one item happens in place in list, icons and columns views.
  - It works for byte names that aren't valid UTF-8, by falling back to the dialog.
  - Batch rename stays a dialog.
  - Undo is unchanged.

**B5 · Progress and results in Plasma notifications.** — **Done 2026-11-30**, checked by
`crates/xx-sys/tests/jobview_fake.rs` and `scripts/e2e/polish-b5-jobs.sh` against a fake
plasmashell on a private bus. Not yet seen in the real Plasma tray, and the eject notification
hasn't been seen with a real drive.
- Dolphin: copies, moves and deletes show in the system tray's job tracker (KIO's
  `org.kde.JobViewServer`) with pause and cancel. Finished jobs and "safe to remove" device events
  raise desktop notifications.
- Today: progress is only shown in the in-window operations panel. There are no desktop
  notifications.
- Done when:
  - Jobs longer than about 1 s register with JobViewServer when it is present, with pause and
    cancel wired to `JobControl`.
  - Finishing a job while the window is unfocused raises an `org.freedesktop.Notifications`
    notification.
  - Unmount, eject and power-off say when the drive is safe to remove.
  - Everything is tested on a private bus.

**B6 · Breadcrumb at narrow widths.** — **Done 2026-11-30**, checked by
`scripts/e2e/polish-b6-header.sh` at 1280, 1000, 800 and 640 px. The whole header had to fit,
not only the crumbs: before, the breadcrumb vanished at 800 px and the window controls fell off
at 640. Now leading segments fold into "…"; below that the search field narrows, becomes a button
(Ctrl+F opens it in the breadcrumb's place), and then the view switcher goes (More ▸ View keeps
its modes).
- Dolphin: leading segments collapse into a menu so the current folder is always visible.
- Today: segments are clipped from the right, so the current folder disappears first. At about
  1100 px with a sidebar there is no empty space left to drag the window by.
- Done when:
  - The last segment is always visible.
  - Hidden leading segments go into a "…" menu.
  - At least 48 px of drag space remains at any width at or above the minimum window size.

**B7 · Clear error and offline states.** — **Done 2026-11-30**, checked by
`scripts/e2e/polish-b7-errors.sh` (deleted while open, permission denied, missing from history)
and GPUI tests in `shell/problems.rs` (dropped share, unmounted drive). The script's dropped-SFTP
case needs FUSE mounts, which a no_new_privs shell can't make; it was skipped in the agent's
shell and should be run once from a normal terminal. Typed paths that don't exist keep the
location bar open with a notice instead, so the typo can be fixed.
- Dolphin:
  - A folder that has disappeared sends you to its nearest existing parent with a message.
  - "Permission denied", an unmounted drive or a dropped network share each get an inline
    message bar with an action (Retry, Mount, Reconnect, Go up).
- Today: there are empty and loading placeholders, but no specific errors or actions.
- Done when: each case above shows a specific message and action in an inline bar (mkit tokens),
  and the watcher handles the folder being deleted while it is open.

**B8 · Trash view columns.** — **Done 2026-11-30**, checked by `scripts/e2e/polish-b8-trash.sh`
against a fixture Trash. Original location (as `~/Documents` inside home) and Deletion time are
Trash-only list columns, sortable, and Trash starts with them, newest first, until its view is
changed. A bar at the top shows the count with Restore (for the selection) and Empty Trash….
- Dolphin: Trash shows "Original location" and "Deletion time" columns, sortable, and has a
  "Restore" bar at the top.
- Today: Restore and Empty are in the context menu, but the original path and deletion date are
  not shown.
- Done when: Details view in Trash has both columns, read from `.trashinfo` and sortable, and
  there is an Empty Trash button in the view.

**B9 · Spring-loaded folders and tabs while dragging.** — **Done 2026-11-30**, checked by
`scripts/e2e/polish-b9-spring.sh` on headless labwc: folder rows, Places entries and tabs open
after 700 ms of drag hover, a drop keeps them open, and a cancelled drag goes back. It includes
a real Wayland drag between two xxplorer processes, both out of one app and into the other. Not
yet run against Dolphin on KWin (the M0 spike's harness).
- Dolphin: hovering a drag over a folder opens it after a delay; hovering over a tab switches to
  it; hovering over a Places entry opens it.
- Today: not supported.
- Done when:
  - Folder rows, tabs and Places react after about 700 ms of drag hover.
  - The original location comes back if the drag is cancelled.
  - Drag-and-drop to and from external apps (M0 R1) still works.

**B10 · Hidden files and emblems.** — **Done 2026-11-30**, checked by
`scripts/e2e/polish-b10-emblems.sh` (pixel comparisons in the list and icon views) and xx-core
tests. Shown hidden items (dotfiles and names in `.hidden`) are drawn at half opacity. Links,
mount points and items this user can't open get a badge from the app's own icon set (`link`,
`drive`, `lock`) on the icon or thumbnail; `design/` has no emblem artwork of its own.
- Dolphin: shows hidden files translucent, and puts emblems on symbolic links, unreadable items
  and mount points.
- Today: neither.
- Done when:
  - Hidden entries render at reduced opacity in every view.
  - Link, lock and mount emblems are drawn as an overlay in a corner of the icon or thumbnail,
    from the icon set in `design/`.

**B11 · Context menu gaps against Dolphin.** — **Done 2026-11-30**, checked by
`scripts/e2e/polish-b11-menus.sh` and xx-ops / xx-desktop tests. A folder's menu has "Open in new
window" beside "Open in new tab"; "Open with" always ends with "Other application…" (a dialog
listing every installed app); New file ends with "Link to file or folder…" (a symbolic link)
and "Link to location (URL)…" (a `Type=Link` `.desktop` file, as Dolphin writes it), both
published without replacing anything and undoable with Ctrl+Z. Select all / Invert stay on the
background menu only: Dolphin's item menu doesn't have them either (plan §11).
- Today the menus already have:
  - Open, Open with, Open in new tab, Open in terminal;
  - Cut, Copy, Paste, Copy path/location, Duplicate here;
  - Rename, Trash, Delete permanently, Restore, Empty Trash;
  - New folder / New file;
  - Sort by, View, Zoom, Show hidden;
  - Add to / Remove from Places;
  - Compress / Extract, service-menu Actions, Properties;
  - split-pane copy and move;
  - the drop menu: Copy here / Move here / Link here.
- Missing compared with Dolphin:
  - "Open in New Window" for a folder;
  - "Other Application…" at the end of Open with;
  - Create New ▸ "Link to File or Folder…" and "Link to Location (URL)…";
  - Select All / Invert on the item menu (only on the background menu today; verify).
- Done when: the missing entries exist, placed per `design/ContextMenu.dc.html`, or each one is
  deliberately dropped with the reason recorded in plan §11.

**B12 · Places sidebar polish.** — **Done 2026-11-30**, checked by
`scripts/e2e/polish-b12-places.sh` and xx-desktop tests. Right-clicking a Places, Devices or
Network entry, a section header or the sidebar's empty space opens Dolphin's menu: Open in New
Tab, Empty Trash (on Trash), Edit…, Hide, Hide Section, Show All Entries, Remove, and Eject /
Unmount / Disconnect on volumes. Everything is written to `user-places.xbel` with Dolphin's own
keys (`IsHidden`, `GroupState-…-IsHidden`, device `<separator>` entries by UDI), and the file
is watched, so changes made in Dolphin show up live and every window stays in step. The inline
eject button on removable devices was already there from M6. Not done: Edit… has no icon
picker and no "Only show when using this application" (Dolphin has both).
- Dolphin's Places entries:
  - have a context menu: Open in New Tab, Edit…, Hide, Remove, Show All;
  - show an inline eject icon on removable devices;
  - let you hide sections.
- Today: you can add a place (drag or "Add to Places") and remove it. The place model knows
  about hidden entries, but there is no Edit…, Hide, Show All or Open in New Tab on Places
  entries, no inline eject icon, and sections can't be hidden.
- Done when: all of the above writes the shared `user-places.xbel` that Dolphin reads, so hidden
  and renamed entries match in both apps.

**B27 · Settings pane, starting with Appearance (requested by the owner, 2026-11-30).** —
**Done 2026-11-30**, checked by `scripts/e2e/polish-b27-settings.sh` and xx-core / xx-ui tests.
"Settings…" in the More menu or Ctrl+Shift+, opens a dialog with sections as vertical tabs and
a form per section. Appearance offers System / Light / Dark / High contrast, applied to every
window at once and saved to `~/.config/xxplorer/config.toml` (`[appearance] theme = …`), keeping
the file's comments and unknown keys. The file is watched, so hand edits apply live; a file
that doesn't parse is reported in the pane and never overwritten. `XXPLORER_THEME` still wins
until a theme is picked in the pane. Light and Dark are the shadcn themes; mkit's plain light
and dark stay reachable only through `XXPLORER_THEME`.
- Dolphin: Configure Dolphin (Ctrl+Shift+,) is one window with sections for Interface, View,
  Previews, Confirmations and so on; colours follow the system scheme.
- Today:
  - The themes exist: `ThemeChoice` in `crates/xx-ui/src/theme.rs` follows the system by default
    and includes shadcn light and dark, plain light and dark, and high contrast.
  - The only way to choose one is the `XXPLORER_THEME` environment variable.
  - There is no settings UI; plan §4.5 reserves `~/.config/xxplorer/config.toml` for settings.
- Done when:
  - "Settings…" in the More (⋯) menu and Ctrl+Shift+, open a settings pane built from mkit's
    `tabs`, `form-layout`, `select` and `switch` (plan §2.4).
  - Its first section, Appearance, offers System / Light / Dark (plus High contrast).
  - The choice applies to every open window immediately, without a restart.
  - The choice is saved to `config.toml` and survives restarts; `XXPLORER_THEME` still
    overrides it for tests.
  - The pane is laid out so later sections (B14 single-click, B16 dates, view defaults,
    confirmations) slot in without redesign.
  - This is the first slice of M7's "settings UI"; B13 (following Plasma's accent colour and
    font) builds on it.

Follow-up to B27: mkit's `FormLayout` takes a new element id per construction, i.e. per frame,
so a click on a control inside it is lost when a frame lands between press and release (the
Tooltip bug again). xxplorer passes `.id()`; fix the default upstream. Its helper text (description
and error) doesn't wrap either: a long line widens the control column past the form's width.
mkit's `Slider` swallowed Escape when no drag was active, so Escape didn't close a dialog with the
slider focused; fixed in mkit PR #7 (`cancel_gesture` propagates, with a test), built here through
the local `[patch]` until it is merged and `MKIT_REV` is bumped. mkit's `Select` list didn't occlude what lay beneath it, so clicking an
option that hung over another control (the Accent colour list over the Scale slider) also hit
that control; the list now `.occlude()`s (same PR #7, with a test; `MultiSelect` looks the same
and isn't used here). The Slider also needed its own fix: it grabbed pointer-down in the capture
phase by bounds, under any overlay, and now hit-tests (PR #7; `PrecisionSlider` does the same and
isn't used here). That was the intermittent B13 accent e2e failure. mkit's `Select` also swallowed Escape with its list
closed (so Escape didn't close Settings after picking an option); fixed locally with a test,
pushed to PR #7.

Follow-up to B2: GPUI keeps a control's tooltip up when that control is pressed, so the
tooltip of a button that opens a menu ("…", More) can sit over the menu's first row. Hide it when
the menu opens, ideally in mkit's `Tooltip`.

B1–B3 are checked by `scripts/e2e/polish-b1-b3.sh` on headless labwc: window titles read through
wlr-foreign-toplevel, thumb-button presses over the listing and over the toolbar, and the Back
tooltip's pixels. The tooltips needed an mkit fix: `Tooltip` gave its wrapper a new element id on
every construction, so any re-render (even the hover highlight) dropped the pending tooltip
before its 500 ms delay. The fix (a label-derived id, plus `.id()`) is on mkit branch
`tooltip-stable-id`, stacked on #3; xxplorer builds it through the local `[patch]` until it is
merged and `MKIT_REV` is bumped. Without the bump the app builds unchanged but shows no tooltips.

## P2 — the finish

**B13 · Follow Plasma's appearance.** — **Accent and live switching done 2026-11-30**, checked by
`scripts/e2e/polish-b13-appearance.sh` (a fake desktop portal flips light/dark while the app
runs) and xx-desktop / xx-ui tests. The accent comes from `kdeglobals` (`[General]
AccentColor`, else the colour scheme's `[Colors:Selection] BackgroundNormal`), is re-read when
the file changes, and replaces the theme's `accent` and `focus` tokens and the selection bars
and rings; text on it is black or white by contrast, and high contrast keeps its own colours.
Settings → Appearance → Accent colour chooses Plasma (default) or the theme's. **Font scale
done 2026-11-30**, checked by `scripts/e2e/polish-b13-text-size.sh`: the whole UI scales with
Plasma's general font size (points / 10, in 5 % steps, 80–160 %), live, like zooming a page:
text, rows, header, sidebar, dialogs and mkit's own sizes. Settings → Appearance → Scale is a
slider (80–160 %, 5 % steps, requested by the owner 2026-11-30) that sets the scale by hand;
"Follow Plasma's font size" (on by default) goes back to Plasma's. Saved as `scale = "plasma"`
or `scale = 125` in `config.toml`. The narrow search field no longer shows the
"Ctrl+F" hint, which never fitted beside the placeholder at that width.
- Follow a live dark/light switch without restarting.
- Take the accent colour from `kdeglobals` and the font scale from the system setting.
- Stay token-driven: map Plasma values onto the mkit theme rather than hard-coding colours
  (AGENTS.md rule).

**B14 · Single-click mode.** — **Done 2026-11-30**, checked by
`scripts/e2e/polish-b14-single-click.sh` and xx-core / xx-desktop tests. `[KDE] SingleClick` in
`kdeglobals` is followed live; Settings → Behaviour → Open items chooses Plasma (default),
Single click or Double click (`[behaviour] click` in `config.toml`). In single-click mode a click
opens, Ctrl/Shift+click select, the second click of a habitual double-click is ignored (it would
open what lands under the pointer in the new folder), rows show the pointing hand, and a round
toggle on the icon's top-left corner (shown on hover, always on selected items) selects without
opening, in the list, icon and column views.
- Honour `SingleClick` in `kdeglobals`, as Dolphin does.
- Add a selection-toggle affordance on hover in single-click mode.

**B15 · File tooltips.** — **Done 2026-11-30**, checked by `scripts/e2e/polish-b15-tooltips.sh`.
Resting the pointer on an item for 700 ms shows a card by the pointer with its thumbnail or icon,
name, kind and size, modified time, and the inspector's extra rows (image dimensions, media
duration and codecs, loaded off the UI thread by the same `item_details` the inspector uses). It
stays away while dragging, typing (and for a second after), renaming, banding, and with a menu,
dialog or Quick Look open; a key press, a click, a scroll or leaving the item hides it. Settings
→ Behaviour → Tooltips turns it off (`[behaviour] tooltips`). Unlike Qt, it also shows over an
inactive window, as GTK's do.
- Dolphin: after hovering an item for a while, shows a tooltip with a preview and key metadata
  (size, dimensions, duration).
- Done when: the same appears, reusing the F11 inspector data, and is off while dragging or
  typing.

**B16 · Relative dates.** — **Done 2026-11-30**, checked by `scripts/e2e/polish-b16-dates.sh` (the
Modified column read back with tesseract) and xx-core tests. Listing date columns show "Today,
14:02", "Yesterday, 09:10", then the full date, in the date and time formats of `LC_TIME`
(read from glibc's locale data, seconds dropped, 12-hour times unpadded as Qt writes them; the
C locale keeps the design's "Nov 30, 2026, 21:14"). The inspector, Properties, the hover tooltip
and the conflict dialog keep the absolute date. Settings → View → Dates switches listings to
absolute (`[view] dates`). Windows repaint at local midnight so "Today" moves on.
- Show "Today, 14:02", "Yesterday, 09:10", then the full date, as Dolphin does.
- Follow the locale; keep the absolute time in the tooltip.

**B17 · Status bar finish.** — **Done 2026-11-30**, checked by `scripts/e2e/polish-b17-status.sh`
(status bar read back with tesseract) and xx-core / xx-ops / xx-ui tests. The status bar sums up
the selection ("1 selected · a.txt · 2.0 KB", "4 selected · 2 folders, 2 files · 3.0 KB"), shows
free space in the warning colour below 5 % or 1 GiB (unit-tested; a nearly full filesystem can't
be made in the e2e), and ends with a zoom slider for the current view's levels. Clipboard
confirmations clear themselves after 4 s. A cleanly finished copy, move or link card offers
Undo (newest card only) and goes away after 8 s; its Undo uses `UndoHistory::undo_if_latest`,
which refuses rather than undo something done since.
- Add a zoom slider.
- On selection, show its total size and count.
- Show a low-free-space warning colour when space is below 5 % or 1 GB.
- Show a short "Copied to clipboard" or "Moved 3 items" confirmation with Undo.

**Owner requests, 2026-11-30 (after B17).** Done, checked by `scripts/e2e/polish-metal-light.sh`,
`scripts/e2e/polish-accent-colours.sh` and the B13 scripts:
- 85 % is the default scale since 2026-12-14, 90 % before (at Plasma's default font size; it follows the font from there).
- The light theme is "metal light": Finder-style grey gradient toolbar across the whole window
  top, grey column header and status bar, cool grey sidebar, white content, blue selections.
- Accent colours can be picked in Settings → Appearance: eight swatches or any `#rrggbb` code.

**B18 · Cursor feedback.** — **Done 2026-11-30** (KWin check still open), checked by
`scripts/e2e/polish-b18-cursors.sh` (labwc, Breeze cursors captured with `grim -c`) and an xx-ui
unit test. GPUI 0.3.5 has no busy or progress cursor shape, so a folder still loading after
300 ms shows an indeterminate mkit `Progress` strip across the top of the view instead; it goes
when the listing finishes and never shows for a quick folder. During a file drag the cursor says
what a drop would do, following Dolphin's keys: the ask-menu cursor with no modifier, copy with
Ctrl, link with Ctrl+Shift, the plain arrow (move) with Shift, and not-allowed over the folder
the files are already in or over themselves; it updates when a modifier is pressed or let go
mid-drag. Resize cursors were already on every resizable edge: list and column-view column
edges, the split-view divider (mkit `SplitPane`) and the window edges; the sidebar has no
splitter. Still to do: look at all of them on KWin with Breeze, and swap the strip for a real
busy cursor if GPUI gains one.
- Show a busy cursor while a folder is loading for more than 300 ms.
- During drags, show copy, move or link cursors according to the modifier keys.
- Show resize cursors on every splitter and column edge, checked on KWin.

**B19 · Scroll and selection memory.** — **Done 2026-11-30**, checked by
`scripts/e2e/polish-b19-b21.sh` (labwc; screens read back with tesseract) and xx-core tests.
Each Back/Forward step remembers the folder's selection and scroll offset as it was left
(`xx_core::history`), and the scroll comes back once the folder is listed, instead of the
selection being revealed. Back into a folder where nothing was selected selects the one you
came out of, as before. Up selects the folder you came from and scrolls it to the middle.
A tab keeps both when you switch away and back, and each pane's selection and scroll are saved
with the session (`session_pane`), so a restart restores them. Column view's per-column
scrolling isn't restored.
- Back, Forward and Up restore the previous scroll position and the selection.
- Going Up selects and reveals the folder you came from.
- Tab restore keeps both.

**B20 · About and help.** — **Done 2026-11-30**, checked by `scripts/e2e/polish-b19-b21.sh`
and xx-ui tests. More (⋯) ends with Keyboard shortcuts (Ctrl+?) and About xxplorer. About shows
the app icon, version, the commit it was built from (`build.rs`) and the Apache-2.0 licence.
The shortcuts sheet is built from the live keymap: every `xxplorer::` binding, under curated
labels in seven sections, with related moves sharing a row and alternatives separated by "or".
A test fails when a bound action has no label.
- An About dialog with the new icon, version, commit and licence.
- A "Keyboard shortcuts" sheet generated from the live keymap.
- Both reachable from the More (⋯) menu.

**B21 · Interaction details to check against Dolphin.** — **Done 2026-11-30**, checked by
`scripts/e2e/polish-b19-b21.sh` and xx-ui tests. Middle-click already closed a tab. Fixed:
location completion offered hidden folders whenever hidden files were shown, and now waits for
a leading "."; Esc cleared the filter before the selection, and now clears the selection
first; Ctrl+click on a place now opens it in a background tab, as a middle click does; a
double click on the empty tab-bar space now opens a tab. Nothing new was found missing. Not in
the e2e: middle-click closing a tab (the virtual pointer has no middle button).
- Typing a path into the location bar autocompletes hidden folders only after typing a leading
  ".".
- Ctrl+click on a Places entry opens a new tab.
- Middle-click on a tab closes it.
- Double-clicking empty tab-bar space opens a new tab.
- Esc clears the selection, then the filter.
- Record any that are missing as their own items.

## P3 — later

- **B22 · Share ▸** — KDE Connect "Send to device", email (Purpose-style), via service menus
  where possible.
- **B23 · Network discovery** — browse SMB/Avahi hosts under Network, instead of only typed
  addresses. Planned as N13 in `docs/share-backlog.md`.
- **B24 · Version-control emblems** — git status on files, as in dolphin-plugins. Run it off the
  UI thread and only inside repositories.
- **B25 · Activities** — "Link to activity" and per-activity recent files, if KActivities is
  running.
- **B26 · Motion** — subtle transitions for zoom, view switches and the sidebar toggle, using
  mkit motion tokens, and respecting reduced-motion.

## Order of work

1. B1, B2 and B3: small, and noticed on day one.
2. B27: the settings pane with light mode, which the owner asked for next.
3. B4 and B7.
4. B6 and B11.
5. B5 and B8.
6. B9 and B10.
7. B12.
8. The P2 items, folded into M7's settings work: B13, B14, B16 and B20 extend the B27 pane.
