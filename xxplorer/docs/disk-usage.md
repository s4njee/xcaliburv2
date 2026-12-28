# Disk Usage

A treemap of what takes up space, with an ncdu-style list beside it (plan: `plan-ncdu.md`).
It runs as a tab in xxplorer or as its own app, `xxdu`.

## Opening it

- **In xxplorer:** Ctrl+Shift+U (the selected folder, else the one shown), "Analyze disk
  usage" in a folder's or the background's context menu or the ⋯ menu, or a drive's sidebar
  menu ▸ Analyze. It opens as a tab, "Disk usage — ‹folder›".
- **As an app:** "Disk Usage" in the launcher (with "Analyze Home" and "Analyze Root"
  actions), or `xxdu [PATH]` (see `man xxdu`). A second launch opens its window in the running
  app. On Windows it is "Disk Usage" in the Start menu, and `xxdu.exe` is in xxplorer's folder,
  `%LocalAppData%\Programs\xxplorer`.

## Reading the map

- Each rectangle's area is its size. Folders have a strip with their name and size; files are
  shaded tiles coloured by type (video, audio, images, archives, …) or by age (blue for the
  oldest, through teal, to amber for the newest). Small files are drawn as part of their
  folder.
- Hover for a tile's size and share; the status bar shows its path.
- The list beside the map shows the same folder: **Folders** (expand with ▸) or the **Largest
  files** under it. The **legend** below lists the file types: hover one to dim the rest, click
  it to keep only that type lit, ▸ for its biggest extensions.
- **On disk / Apparent** switches between the space files take (what deleting frees) and their
  lengths. **Type / Age** switches the colours.

## Moving around

| Key | Does |
|---|---|
| Click, ↑ ↓, `j` `k` | Select (the map and the list follow each other) |
| Double-click, Enter, `l` | Zoom into a folder |
| Backspace, ←, `h`, Alt+←, mouse Back | Zoom out |
| Mouse wheel | Zoom in toward the pointer, or out |
| → | Expand or collapse the selected folder in the list |
| `a` | On disk or apparent sizes |
| F5 | Rescan |
| Shift+F10, Menu | The selected item's menu |
| Delete / Shift+Delete | Move to Trash / delete permanently |
| Ctrl+Z | Undo the last trash |

All of them are in xxplorer's Keyboard shortcuts sheet (Ctrl+?) under "Disk usage".

## Acting on items

The menu (right-click) has Open, Open with, Show in xxplorer, Open in terminal, Copy path,
Properties, Rescan this folder, Skip in this session's scans, Move to Trash and Delete
permanently. In the Disk Usage app, Show in xxplorer is "Show in file manager": it and
Properties open in your default file manager, xxplorer or another.

Before trashing or deleting, xxplorer checks the item still is what the scan saw: same kind,
modified time, size, and drive. If it changed, nothing happens and the status bar says why;
rescan its folder first. Trash can be undone with Ctrl+Z; permanent delete asks first, with the
size and item count.

## Settings

Settings ▸ Disk usage, or `[diskusage]` in `~/.config/xxplorer/config.toml`:

| Key | Default | |
|---|---|---|
| `size` | `"allocated"` | `allocated` or `apparent`: a new tab's starting choice |
| `colours` | `"type"` | `type` or `age` |
| `cushions` | `true` | shaded tiles (always flat in high contrast) |
| `labels` | `true` | folder names on the map |
| `min_tile` | `4` | pixels; smaller items are drawn as part of their folder |
| `one_filesystem` | `true` | don't cross into other drives |
| `hidden` | `"include"` | `include` hidden items, or `follow` the file views' rules |
| `exclude` | `[]` | names or paths not entered, like `["node_modules", "/proc"]` |
| `cache_scans` | `true` | keep the last scan of each folder and show it at once next time |
| `threads` | `"auto"` | scan threads: `auto` or a number |

Cached scans live in `~/.cache/xxplorer/du/` and are shown with their age ("scanned 3 days
ago"); Rescan for a fresh one. `--exclude`, `--one-file-system` (`-x`), and
`--no-one-file-system` start a fresh scan and leave the shared cache alone.

## ncdu

`xxdu --export FILE.json PATH` writes ncdu's format; `xxdu --import FILE.json` opens an ncdu
export (from `ncdu -o`, say on a server) in a window.
