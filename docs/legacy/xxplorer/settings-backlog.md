# Settings backlog — a pane as complete as Dolphin's and Explorer's

The settings pane (polish B27) has three sections today:
- **Appearance:** theme, icon style, accent colour, scale.
- **Behaviour:** single or double click, item tooltips.
- **View:** relative or absolute dates.

This backlog lists what it needs to match Configure Dolphin (Ctrl+Shift+,) and Windows File
Explorer's Folder Options. It also covers the trash, recycle-bin and search settings both of
those reach from elsewhere.

"Today" was checked against the code on 2026-12-01. Each item gives:
- what Dolphin does and what Explorer does;
- what xxplorer does now;
- the proposed setting and its `config.toml` key;
- when the item is done.

**Priorities** (the same as `docs/polish-backlog.md`)
- **P1:** you'd look for it in the first week. Finish before M7's "switch the default" step.
- **P2:** what makes the pane feel complete. Fold into M7/M8.
- **P3:** nice to have after 1.0.

## Ground rules for every item

- **Storage:**
  - The setting lives in `~/.config/xxplorer/config.toml`, read and written through
    `xx_core::config`.
  - Saving edits only the keys that changed and keeps the owner's comments, as B27 does.
  - Per-folder state, such as view mode, sort and zoom, stays in the views file. It is not
    copied into config.toml.
- **Live:** a change applies to every open window without a restart, whether made in the pane or
  by editing the file.
- **Defaults:** match Dolphin's defaults unless the design says otherwise. Where Plasma has a
  global setting (click style, accent, font, terminal, icon theme), offer "Follow Plasma" and
  make it the default, as Click and Accent already do.
- **Headless:** parsing, defaults and the behaviour a setting drives are unit-tested in xx-core or
  xx-desktop. The pane and the effect on screen get an e2e check on headless labwc.
- **Scope:** a setting that changes what's on disk (trash limits, the default file manager)
  says so in its description, and asks before acting if it affects other apps.
- **mkit only:** build the pane from mkit components. Anything missing (a list editor, a number
  field, a colour well) is added to mkit upstream first.

## The pane's sections

| Section | What's in it | Items |
|---|---|---|
| General | Startup, windows and tabs, title and location bar | S10–S14 |
| Appearance | Theme, icons, accent, scale *(exists)*, plus fonts and density | S30, S31 |
| Files & folders | Hidden items, extensions, sorting, sizes, dates, permissions | S1–S7 |
| View | Default view, per-folder or global, columns, icon labels | S15–S19 |
| Behaviour | Click *(exists)*, tooltips *(exists)*, typing, drag and drop, archives, executables | S20–S25 |
| Previews | Thumbnails, file types, size limits, preview pane | S26–S28 |
| Confirmations | Every "Are you sure?" in one list | S8 |
| Trash | Size and age limits | S9 |
| Sidebar & status bar | Places sections, devices, status bar items | S32, S33 |
| Context menu | Built-in items and service menus | S34 |
| Search | Defaults for search and filter-as-you-type | S35 |
| Privacy | Recents, history and the thumbnail cache | S36 |
| Keyboard | Preset and shortcut editor (M7) | S37 |
| Advanced | Default file manager, Dolphin import, reset, open config.toml | S38–S41 |

The pane also needs a way to find a setting in all these sections (S29).

## P1 — the first week

**S1 · Hidden items, including dot-folders.** (The owner's example.) — **Done 2026-12-01**,
checked by `scripts/e2e/settings-s1-hidden.sh` and xx-core / xx-ui tests.
- What landed:
  - The `[files]` keys below are in `config.toml`. They also appear in a new Settings section,
    "Files & folders", where patterns are typed comma-separated and invalid globs are flagged.
  - Ctrl+H choices are kept in `~/.local/state/xxplorer/hidden`, not in the views file.
    Folder mode's last-used view settings seed new folders, which would have spread one
    folder's Ctrl+H to every folder.
  - Each column in column view follows its own folder's choice. A hidden folder the path goes
    through stays in its parent's column.
  - The settings pane grew to 480 units, so Appearance fits (it used to run past Close). In a
    window too short for that, the section scrolls.
- The Folders tree (F7, 2026-12-03) uses the same rules, each folder by its own Ctrl+H choice.
- Dolphin:
  - Ctrl+H or Alt+. shows and hides dotfiles and anything named in a folder's `.hidden`.
  - The choice is a view property, so it is remembered per folder or globally, like the view
    mode.
  - View ▸ General has "Sort hidden files last".
- Explorer:
  - The View ▸ Show ▸ "Hidden items" toggle.
  - Folder Options ▸ "Hidden files and folders" (show or hide) and "Hide protected operating
    system files".
- Today:
  - `ToggleHidden` (Ctrl+H, Alt+.) flips a per-pane flag that starts off in every new pane.
  - It isn't remembered per folder, per tab or across restarts.
  - `.hidden` is honoured, and shown hidden items are drawn translucent (B10).
  - Hidden items sort among the rest.
  - There is no way to hide dot-folders while still showing dotfiles.
- Setting (`[files]`):
  - `show_hidden = false`: the starting state for folders without their own setting.
  - `remember_hidden = "folder"`: `folder` remembers Ctrl+H per folder, like Dolphin. `global`
    makes one toggle apply everywhere.
  - `hidden_folders = "with-files"`: `with-files` shows dot-folders whenever hidden items are
    shown. `hide` keeps dot-folders hidden even then, so `~` shows `.bashrc` but not `.cache`,
    `.local` and `.mozilla`.
  - `honour_hidden_file = true`: whether names listed in `.hidden` count as hidden.
  - `hidden_last = true`: sort hidden items after the others, as Dolphin does.
  - `hide_patterns = []`: globs that are always treated as hidden, such as `*~`, `*.bak`,
    `__pycache__` or `node_modules`. Nautilus's "hide backup files" is the precedent. Edited
    as a list.
- Done when:
  - Each option works in list, icon and column views and in the sidebar's folder tree, once
    that exists.
  - Ctrl+H flips the current folder's state, and that state survives navigation, tabs and a
    restart.
  - Item counts in the status bar and on folders ("12 items") follow the same rules.
  - The e2e check toggles each option in a home folder of fixtures and reads the list back
    through D-Bus `Locations`.

**S2 · File extensions.** — **Done 2026-12-02** (`[files] extensions`), checked by
`scripts/e2e/m7-settings-p1.sh`. Only the drawn name changes: screen readers, rename,
type-ahead and the filter keep the whole name, and the setting sits under Settings ▸ View.
- Dolphin: always shows full names. Rename preselects the name without its extension.
- Explorer: "Hide extensions for known file types" (on by default) and the View ▸ Show ▸ "File
  name extensions" toggle.
- Today: full names are always shown.
- Setting: `[files] extensions = "show"`, with `show`, `hide-known` (hide when the MIME type is
  known and an app can open it) or `hide-all`. The Extension column (S17) stays available
  either way.
- Done when:
  - Names draw without the extension in every view.
  - Rename still edits the full name.
  - Type-ahead and filtering match the shown name and the full name.
  - The Kind column keeps the type visible.

**S3 · Sorting rules.** — **Done 2026-12-02**, checked by `scripts/e2e/m7-settings.sh`
(a hand edit re-sorts the open folder) and xx-core / xx-ui tests. The switches sit under
Settings ▸ View ▸ Names and Folders. A search's results follow the rules too.
- Dolphin: "Natural sorting" (on) and "Case-sensitive sorting" (off). Folders first is a
  per-folder view property.
- Explorer: numerical sorting is always on, and folders always come first.
- Today:
  - Sorting is always natural and case-insensitive (`xx_core::sort::natural_cmp`).
  - Folders first is a per-folder view property, defaulting to on.
- Setting (`[files]`):
  - `natural_sort = true`.
  - `case_sensitive = false`.
  - `folders_first = true`: the default for folders that haven't set their own.
- Done when: all three apply live to open listings, and the sort tests cover each combination.

**S8 · Confirmations.** — **Done 2026-12-02** (Settings ▸ Confirmations), checked by
`scripts/e2e/m7-settings-p1.sh`. "Closing a window with tabs" covers the close button and the
compositor's close, not Ctrl+Q. Disk usage's Trash from the map (S46) doesn't follow it yet.
- Dolphin: Configure ▸ Confirmations asks before:
  - moving to the trash;
  - deleting;
  - emptying the trash;
  - closing a window with several tabs;
  - closing with a program running in the embedded terminal.
  - It also has "When opening an executable file: run, open or ask", and a choice of
    whether renaming several files opens the batch dialog.
- Explorer: "Display delete confirmation dialog" in the Recycle Bin properties.
- Today:
  - Permanent delete and empty trash always ask (`confirm_delete`, `confirm_empty_trash`).
  - Moving to the trash never asks.
  - Closing a window with tabs never asks.
- Setting (`[confirm]`):
  - `trash = false`.
  - `delete = true`.
  - `empty_trash = true`.
  - `close_tabs = false`.
  - `run_executables = "ask"` (see S24).
- Done when:
  - Every confirmation dialog has a "Don't ask again" checkbox that sets its key.
  - The pane lists all of them in one place.
  - Undo for trash stays available whatever the setting.

**S10 · Startup.** — **Done 2026-12-02** (Settings ▸ General), checked by
`scripts/e2e/m7-settings.sh`. A missing folder opens Home with an info bar saying so.
`startup_split` applies to every new window, as Dolphin's does, but not to restored ones.
- Dolphin: "Show on startup" offers Home, a folder, or the last session (Restore session),
  plus "Begin in split view mode".
- Explorer: "Open File Explorer to" Home or This PC, and "Restore previous folder windows at
  logon".
- Today: the last session is always restored (B19), and a fresh start opens Home.
- Setting (`[general]`):
  - `startup = "session"`: `session`, `home` or a path.
  - `startup_split = false`.
- Done when:
  - `home` and a path ignore the saved session but still save it, so switching back to
    `session` restores it.
  - A path that no longer exists falls back to Home with a notice.
  - An explicit `xxplorer <path>` always wins.

**S12 · Tabs and windows.** — **Done 2026-12-02** (Settings ▸ General), checked by
`scripts/e2e/m7-settings-p1.sh` (`external_open` tab and window, `split_close`). The defaults
keep what the app already did: `external_open = "reuse"` and `tab_bar = "when-needed"`
(plan §11). Not covered end to end: `tab_bar` and `middle_click` (pane tests only).
- Dolphin:
  - Opening a folder from another app can reuse a window or open a new tab.
  - "Open new folders in tabs".
  - "Show tab bar: always or when needed".
  - "Close active pane when turning off split view".
  - "Switch between split views with the Tab key".
- Explorer: "Open each folder in the same window" or "in its own window", and
  Ctrl+double-click opens a new window.
- Today:
  - A second launch opens a new window.
  - Middle-click on a folder opens a background tab.
  - The tab bar always shows.
  - Split view closes the inactive pane.
- Setting (`[general]`):
  - `external_open = "tab"`: what happens when another app or `FileManager1` asks to open a
    folder. `tab`, `window` or `reuse`.
  - `tab_bar = "always"`: `always` or `when-needed`.
  - `middle_click = "background-tab"`: `background-tab`, `foreground-tab` or `window`.
  - `split_close = "inactive"`: which pane goes when split view is turned off.
- Done when: each option is covered by an e2e run over a private D-Bus `ShowFolders` call and
  the keyboard helper.

**S20 · Typing in a folder.** — **Done 2026-12-02** (Settings ▸ Behaviour ▸ Typing), checked
by `scripts/e2e/m7-settings.sh`. `search` waits 600 ms after the last key.
- Dolphin: typing jumps to the first match (type-ahead), and the filter bar is separate
  (Ctrl+I).
- Explorer: "When typing into list view" offers "Select the typed item in the view" or
  "Automatically type into the Search Box".
- Today: typing selects the first match (type-ahead). Filter-as-you-type is separate.
- Setting: `[behaviour] typing = "select"`, with `select` (type-ahead), `filter` (typing
  starts the folder filter) or `search` (starts a recursive search, once M7 search lands).
- Done when: each mode works in all three views, and Escape undoes the typing in each.

**S24 · Opening executables and scripts.** — **Done 2026-12-02** (Settings ▸ Behaviour ▸
Programs; `xx_desktop::executables`), checked by `scripts/e2e/m7-settings-p1.sh`. A program is
an ELF binary or a `#!` script with an executable bit. Opening several files at once opens them
and never runs them. Open starts the type's default app itself: on Plasma `xdg-open` goes
through KIO, which refuses executable files ("launching executables is not allowed in this
context"). With no app for the type (an ELF binary), the dialog offers only Run and Run in
terminal.
- Dolphin: Confirmations ▸ "When opening an executable file" offers Run script, Open in the
  application, or Ask what to do.
- Explorer: double-clicking runs executables, with a SmartScreen and Mark-of-the-Web prompt for
  downloaded ones.
- Today: `open_file` hands the file to its MIME default, so an executable shell script opens in
  the editor and a binary goes through `xdg-open`.
- Setting: `[confirm] run_executables = "ask"`, with `ask`, `run` or `open`. `ask` shows Run,
  Run in terminal, Open, and "Remember".
- Done when:
  - Scripts and ELF binaries with the executable bit follow the setting.
  - Files without the executable bit always open.
  - Run in terminal uses the terminal from `launch.rs`.
  - Nothing ever runs from a removable or network mount without asking, whatever the setting.
    Decision for §11.

**S26 · Thumbnails.** — **Done 2026-12-02** (Settings ▸ Previews), checked by xx-core
tests and the pane test; no e2e looks at the thumbnails yet. The helper gets the size limit in
`XXPLORER_THUMB_MAX_BYTES`. `kind_badge` isn't built (left for S28).
- Dolphin:
  - Configure ▸ Previews lists every thumbnailer plugin, each with a checkbox.
  - "Skip previews for remote files above N MiB" and a local file size limit.
  - "Show previews" is a per-folder view property, toggled by the toolbar's "Preview" button
    (S28).
- Explorer: "Always show icons, never thumbnails" and "Display file icon on thumbnails".
- Today:
  - Thumbnails are on everywhere, and only the `XXPLORER_THUMBNAILS=0` environment variable
    turns them off.
  - Fixed limits: 100 MB for the built-in decoders (`MAX_BUILTIN_BYTES`) and 512 MiB for
    helper data.
  - Network and FUSE mounts never get thumbnails. (Corrected 2026-12-21, N18: this said
    remote mounts were treated like local ones.)
- Setting (`[previews]`):
  - `enabled = true`.
  - `local_limit_mb = 100`.
  - `remote = false`: whether to thumbnail files on SFTP, SMB and FUSE mounts.
  - `remote_limit_mb = 10`.
  - `folders = true`: the 2×2 folder previews.
  - `types = {}`: per-type switches (images, video, PDF, fonts, text, office, archives,
    thumbnailer `.thumbnailer` entries).
  - `kind_badge = true`: draw the kind icon on thumbnails, as Explorer does.
- Done when:
  - Each limit and type switch is honoured by `xx-thumb` and by the queue in `thumbnails.rs`.
  - Turning a type off drops cached thumbnails from view without deleting the shared
    `~/.cache/thumbnails`.
  - The environment variable still overrides everything, for tests.

## P2 — a complete pane

**S4 · Folder sizes.**
- Dolphin: Details view ▸ "Folder size displayed as" none, number of items, or size of contents
  (with a depth limit).
- Explorer: "Display file size information in folder tips".
- Today: folders show "–" in the Size column. Item counts are worked out in the background for
  some views (`count_visible`).
- Setting: `[files] folder_size = "items"`, with `none`, `items` or `size`. `size_depth = 3`
  is used with `size`.
- Done when:
  - `size` is computed in the background, cancellable, and cached per folder until its mtime
    changes.
  - Sorting by size uses whatever is shown.
  - Network mounts never recurse unless `previews.remote` is on.

**S5 · Size units.**
- Dolphin: follows Plasma's KFormat. Binary units (KiB) are the default, and decimal is set
  in System Settings.
- Explorer: binary values with "KB" labels.
- Today: one fixed format.
- Setting: `[files] size_units = "plasma"`, with `plasma`, `decimal` (kB, MB) or `binary` (KiB,
  MiB).
- Done when: the list, the status bar, Properties, the job progress and the preview pane all use
  the setting.

**S6 · Dates and times.** The relative/absolute choice already exists (`[view] dates`).
- Dolphin: relative dates on or off, otherwise the locale's format.
- Explorer: follows the Windows region format.
- Next:
  - `[view] date_format = "locale"`, with `locale`, `iso` (2026-12-01 14:02) or a custom
    strftime pattern.
  - `time_24h = "locale"`.
- Done when: absolute dates in every place listed in S5 follow the format, and the "Today" and
  "Yesterday" rules still apply in relative mode.

**S7 · Permissions display.**
- Dolphin: "Permissions style" is symbolic (`-rw-r--r--`), numeric (644) or combined.
- Today: the Permissions column (`Column::Permissions`) and Properties use one fixed style.
- Setting: `[files] permissions = "symbolic"`, with `symbolic`, `numeric` or `combined`.
- Done when: the column and Properties' summary follow it.

**S9 · Trash limits.**
- Dolphin: Configure ▸ Trash offers "Delete files older than N days", "Limit to N% of the
  disk", and "When the limit is reached" (warn, delete oldest, delete largest). It is stored
  per trash folder in `~/.config/ktrashrc`.
- Explorer: per-drive maximum size and "Don't move files to the Recycle Bin".
- Today: no limits. Items stay in the trash until it is emptied.
- Setting: read and write `ktrashrc` itself rather than config.toml, so Dolphin, KIO and
  xxplorer share one policy. The keys are `Days`, `Percent`, `UseTimeLimit`, `UseSizeLimit`
  and `LimitReachedAction`, per trash directory.
  - Also: `[trash] permanent_on = []`, a list of mounts where Delete skips the trash. Explorer's
    "Don't move files to the Recycle Bin" is the precedent.
- Done when:
  - Expiry runs at startup and after each trash operation through `xx-ops`, journaled like
    other deletes.
  - It is tested with fault injection.
  - The pane shows each trash folder (home and each mounted device) with its own limits.

**S11 · Title and location bar.**
- Dolphin: "Show full path inside title bar" and "Make location bar editable by default".
  The location bar is either a breadcrumb or an editable path.
- Explorer: "Display the full path in the title bar".
- Today: the title is "‹folder› — xxplorer" (B1), and the location bar is a breadcrumb until
  Ctrl+L.
- Setting (`[general]`):
  - `title_full_path = false`.
  - `location_editable = false`.
- Done when: both apply to open windows, and the editable bar keeps tab completion (B21).

**S13 · Window size and position.**
- Dolphin: remembers its size. KWin places the window.
- Today: the size is saved with the session.
- Setting: `[general] new_window_size = "last"`, with `last` or `default`.
- Done when: new windows (Ctrl+N or an external open) follow it, and the session restore
  is unaffected.

**S14 · Instances.**
- Dolphin: always one process, plus a `--new-window` flag.
- Explorer: "Launch folder windows in a separate process".
- Today: single instance. `XXPLORER_MULTI_INSTANCE` exists for tests.
- Decision for §11 first: is a separate process per window worth offering? Probably not. If
  not, record the reason and drop this item.

**S15 · View properties: per folder or global.**
- Dolphin: "Remember display style for each folder" or "Use common display style for all
  folders", plus View ▸ Adjust View Display Style ▸ "Apply to all sub-folders".
- Explorer: Folder Options ▸ View ▸ "Apply to Folders" and "Reset Folders".
- Today: the views file already has a global override (`@global`) and per-folder entries.
  There's no UI to choose between them, apply to sub-folders, or reset.
- Setting: `[view] properties = "folder"`, with `folder` or `global`. Pane buttons: "Apply this
  folder's view to all folders" and "Forget all per-folder views" (asks first).
- Done when:
  - Switching modes keeps the per-folder entries, so switching back restores them.
  - Reset clears them with undo for the session.
  - A tested `ViewStore` API backs all of it.

**S16 · Default view for new folders.**
- Dolphin: View ▸ General sets the default view mode, icon size, preview size and so on for
  folders with no saved properties.
- Today: List view at the default zoom, with Modified, Size and Kind columns
  (`ViewSettings::default`).
- Setting:
  - `[view] default_mode = "list"`.
  - `[view] default_icon_zoom`.
  - `[view] default_list_zoom`.
  - `[view] default_columns = ["modified", "size", "kind"]`.
- Done when: new folders open with these values, and existing per-folder entries are untouched.

**S17 · Columns.**
- Dolphin: right-click a column header to pick from more than 20 columns. Configure has
  "Expandable folders" for Details view.
- Explorer: "Choose details" offers hundreds of properties.
- Today: twelve columns can be picked per folder from the header.
- Setting: the pane mirrors the header menu for the default column set (S16) and orders columns
  by drag. Expandable folders are a separate §5 "later" row; when they land, they get
  `[view] expandable_folders = false` here.
- Done when: the column list in the pane and the header menu stay in sync.

**S18 · Icon view labels.**
- Dolphin: Icons view ▸ label width and "Maximum lines" (1–4), plus the font.
- Explorer: no setting. Labels wrap to two lines and expand on selection.
- Setting: `[view] icon_label_lines = 2` (1–4).
- Done when: the icon grid lays out with the configured lines, and selected items expand to show
  the full name.

**S19 · Preview pane.**
- Dolphin: the Information panel has its own settings, a choice of which metadata to show and
  "Show preview".
- Explorer: "Show preview handlers in preview pane".
- Today: the preview pane (F11) shows a fixed set of rows.
- Setting:
  - `[preview] fields = [...]`: which metadata rows show.
  - `[preview] play_media = true`: whether audio and video play inline.
- Done when: the pane is controlled by both keys and opens at the width it was last left at.

**S21 · Rename.**
- Dolphin: "Rename inline" on or off, and the batch rename dialog for several items.
- Explorer: renames in place. F2 on several items renames them all with (1), (2) and so on.
- Today: rename happens in place (B4), with batch rename as a dialog.
- Setting:
  - `[behaviour] rename = "inline"`: `inline` or `dialog`.
  - `[behaviour] rename_select = "stem"`: `stem` or `all`, which part is selected first.
- Done when: both apply in all three views.

**S22 · Drag and drop.**
- Dolphin: dropping shows a Move, Copy or Link menu unless a modifier is held, configurable as
  "always move". It also has "Open folders during drag operations" (spring-loading).
- Explorer: the same drive moves and another drive copies.
- Today: spring-loading is on, and drops follow fixed rules.
- Setting (`[behaviour]`):
  - `drop = "menu"`: `menu`, `move`, or `auto` (Explorer's same-device rule).
  - `spring_loading = true`.
  - `spring_delay_ms = 750`.
- Done when: each choice is covered by the DnD e2e on labwc, and a KWin check is run with the
  owner's OK.

**S23 · Archives.** — **Done 2026-12-01** as part of `plan-extract.md` E5: Settings →
Archives, with the rest of the `[archives]` keys (plan-extract §9).
- Dolphin: "Open archives as folder".
- Explorer: zip files always open as folders.
- Setting: `[archives] open = "browse"`, with `browse` (the archive browser) or `app` (the
  MIME default, such as Ark). It moved from the proposed `[behaviour] archives` to sit with the
  other archive keys.
- Double click and Enter go through `file_or_archive`, which respects it; Extract ▸ Open in
  Archive Browser stays available either way.

**S25 · Selection.**
- Dolphin: "Show selection marker" and the single-click select toggle.
- Explorer: "Use check boxes to select items".
- Today: the select toggle shows only in single-click mode (B14).
- Setting: `[behaviour] select_toggles = "single-click"`, with `single-click`, `always` or
  `never`.
- Done when: the toggle draws and behaves the same in all three views.

**S27 · Thumbnail cache.**
- Dolphin: no setting. KIO shares `~/.cache/thumbnails`.
- Explorer: Disk Cleanup ▸ Thumbnails.
- Setting: none. The pane shows the cache size and a "Clear thumbnails" button that asks first.
- Done when: the size is computed in the background, and clearing deletes only the freedesktop
  thumbnail folders.

**S29 · Find a setting.**
- Dolphin: KCM-style search across pages.
- Explorer: none (Windows Settings has one).
- Today: three sections, no search.
- Done when:
  - A search field above the section list filters rows by label, description and keywords
    (for example "dotfiles" finds S1).
  - Each section's tab shows how many rows match.
  - Enter jumps to the first match.

**S30 · Fonts.**
- Dolphin: Configure ▸ View ▸ "Label font" (system font or a custom one) per view mode.
- Today: the mkit theme's font scaled by Appearance ▸ Scale, which follows Plasma's point size.
- Setting: `[appearance] font = "system"`, with `system` or a family name, plus `mono_font` for
  the preview pane's text and code.
- Done when: the pane picks from installed families, and the font applies live.

**S32 · Sidebar.**
- Dolphin: Places panel sections (Places, Remote, Recent, Search For, Devices) are each hidden
  through a right-click, plus "Hide empty sections" and the icon size.
- Explorer: Navigation pane ▸ "Show all folders", "Expand to open folder", "Show libraries" and
  "Hide empty drives".
- Today: Places, Devices and Network show. Places can be hidden one by one through
  `user-places.xbel`.
- Setting (`[sidebar]`):
  - `sections = { places = true, devices = true, network = true, recent = true, tags = true }`.
  - `hide_empty_drives = false`.
  - `show_usage_bars = true`.
  - `hide_system_mounts = true`.
- Done when: each option applies live, the xbel file stays the source of truth for places, and
  the device list tests cover the filters.

**S33 · Status bar.**
- Dolphin: "Show status bar" (on, small or off), "Show zoom slider" and "Show space
  information".
- Explorer: "Show status bar".
- Today: the status bar always shows, with the breadcrumb, counts, free space and zoom.
- Setting: `[statusbar] mode = "full"`, with `full`, `compact` or `hidden`, plus `zoom = true`
  and `free_space = true`.
- Done when: hiding the status bar keeps its information reachable (the selection size moves to
  the window title or the preview pane), and the layout tests at narrow widths still pass.

**S34 · Context menu.**
- Dolphin:
  - Configure ▸ Context Menu lists the built-in items ("Copy location", "Duplicate here", "Open
    in new tab", "Add to Places", "Delete" alongside "Move to Trash" and others), each with a
    checkbox.
  - It also lists every installed service menu, each with a checkbox.
- Explorer: none (registry edits).
- Today: the built-in items are fixed, and service menus (M6) all show.
- Setting:
  - `[menu] hide = []`: ids of built-in items to hide.
  - `[menu] servicemenus_disabled = []`: desktop file ids. Dolphin keeps these in
    `kservicemenurc`; read that too, so a choice made in Dolphin carries over.
  - `[menu] show_delete = false`: Delete next to Move to Trash.
- Done when: the pane lists every item and service menu grouped as the menu shows them, and the
  B11 e2e menu checks still pass with defaults.

**S35 · Search.** Depends on M7's search work.
- Dolphin: KRunner and Baloo settings live in System Settings. The search bar remembers "From
  here / Everywhere" and "Filename / Content".
- Explorer: Folder Options ▸ Search offers "Don't use the index", "Include system directories",
  "Include compressed files" and "Always search file names and contents".
- Setting (`[search]`):
  - `scope = "here"`.
  - `content = false`.
  - `hidden = "follow-view"`: `follow-view`, `include` or `exclude`. Ties to S1.
  - `archives = false`.
  - `use_index = "auto"`: use Baloo when it's running.
  - `exclude = []`: globs.
- Done when: each default is honoured by M7's search and is visible in the search bar's own
  menu.

**S36 · Privacy and recents.**
- Dolphin: "Remember opened files" and the Activities privacy settings live in System Settings.
  Recent Files and Recent Locations are in Places.
- Explorer: "Show recently used files", "Show frequently used folders", and "Clear File Explorer
  history".
- Setting (`[privacy]`):
  - `record_recent = true`: write to `recently-used.xbel` when opening files.
  - `show_recent = true`.
  - `frecency = true`: the location bar's suggestions.
  - Pane buttons: "Clear recent files" and "Clear location history", each asking first.
- Done when: turning off recording stops all writes, and clearing affects only xxplorer's own
  entries in the shared xbel file. That rule goes in §11.

**S37 · Keyboard.** M7 already schedules the keymap presets and the shortcut editor
(`keymap.toml`, plan §4.5).
- Done when: the pane has a Keyboard section that picks the preset (Dolphin or Finder) and opens
  the editor. The shortcuts sheet (B20) reflects edits live.

**S38 · Default file manager.**
- Dolphin: not in Dolphin. System Settings ▸ Default Applications ▸ File manager.
- Explorer: not applicable.
- Today: M7's "switch the default" step does this by hand.
- Setting: a row in Advanced showing the current default for `inode/directory` and who owns
  `org.freedesktop.FileManager1`, with a "Make xxplorer the default" button.
- Done when:
  - The button writes `mimeapps.list` through `set_user_default_app` and says it affects
    other apps.
  - It is never run by e2e on the owner's session (AGENTS.md). The e2e uses a private
    `XDG_CONFIG_HOME`.

**S39 · Import from Dolphin.**
- Today: none.
- Done when:
  - A one-time "Import Dolphin settings" button reads `dolphinrc`, `kservicemenurc` and
    `ktrashrc`, and maps every key that has an equivalent here: startup, split view, hidden
    files, natural sort, previews, confirmations, the tab bar and the status bar.
  - It then shows what changed and what had no equivalent.
  - The mapping is a tested table in xx-desktop.

## P3 — after 1.0

**S28 · Per-folder preview toggle.** Dolphin's toolbar "Preview" button turns thumbnails off for
one folder, such as a slow camera card. It would be a view property. It is done when it is
remembered like the view mode and shown in View ▸.

**S31 · Density.** Spacing presets (compact, comfortable), as mkit's Subcompact design system
allows (mkit PR #2). It is done when the row height, padding and sidebar spacing follow
`[appearance] density`, with screenshots in all three themes.

**S40 · Reset and the file.**
- Advanced has three controls:
  - "Open config.toml" opens it in the default text editor.
  - "Reset this section" resets only that section's keys.
  - "Reset all settings" moves the old file to `config.toml.bak` first.
- It is done when the reset keeps the owner's unknown keys and comments outside the reset keys.

**S41 · Logging and diagnostics.** `XXPLORER_LOG` exists. Advanced gets "Save a diagnostics
report…", covering the version, commit, theme, the redacted config and recent warnings, for bug
reports. It is done when the report contains no paths under `$HOME` beyond `~`.

## Disk usage (plan-ncdu.md §10)

Added when Disk Usage D4 started, 2026-12-02. S42–S45 are **done** (`[diskusage]` keys and
Settings → Disk usage, checked by `scripts/e2e/du-view.sh` and `xx-core` tests).

**S42 · Disk usage sizes and colours.** — **Done 2026-12-02.** `size` (`allocated`, the
default, or `apparent`) and `colours` (`type` or `age`) are the toolbar's starting choices in
a new disk usage tab; the toolbar still switches them per tab.

**S43 · The map's look.** — **Done 2026-12-02.** `cushions` (shaded tiles; flat in high
contrast regardless), `labels` (folder names on header strips) and `min_tile` (2–16 px in the
pane, 1–64 in the file) apply at once to open tabs.

**S44 · What a scan covers.** — **Done 2026-12-02.** `one_filesystem`, `hidden` (`include`
or `follow` the S1 rules), `exclude` (globs; a pattern with `/` matches a path) and `threads`
(`auto` or a number; file only) apply to the next scan. A tab's menu also has "Skip in this
session's scans", which isn't saved.

**S45 · Scan cache.** — **Done 2026-12-02.** `cache_scans` keeps the last scan of each folder
in `~/.cache/xxplorer/du/` (ncdu JSON, zstd) and shows it at once next time, with its age;
Rescan scans afresh.

**S46 · Disk usage confirmations.** Trash from the map follows S8's confirmation setting once
S8 exists (today it doesn't ask; permanent delete always asks, with the size and item count).

## Order of work

1. **S1, S3 and S10 first.** They are the settings people look for, and S1 needs per-folder
   storage that S15 reuses.
2. **S8, S24, S20, S12, S2, S26:** the rest of P1 (done 2026-12-02).
3. **Before the P2 rows fill it:** move the pane to the section list above, with S29's search.
4. **P2 in section order.** S9 and S38 touch shared files, so each needs a §11 decision row
   before code.
