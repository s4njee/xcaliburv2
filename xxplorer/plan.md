# xxplorer — plan

A Finder-style file manager for Linux, written in Rust on GPUI with the **mkit** component kit, built
to replace **Dolphin** as the daily-driver file manager on KDE Plasma (Wayland).

> **For agents.** This file is the single source of truth for scope, architecture and order of
> work. It is written to be usable with no other context: every input it relies on is checked into
> this repository or fetched by a script in it (§2). Start with §0, then work the milestone that is
> marked current in §9. `AGENTS.md` holds the working agreement.

---

## 0. Quick start for any agent

| What | Where (repo-relative; repo root is `/home/sanjee/Projects/xxplorer` on the owner's machine) |
|---|---|
| This plan | `plan.md` |
| Working agreement | `AGENTS.md` (`CLAUDE.md` points to it) |
| UI design (source of truth for look) | `design/` — see §3 |
| Design tokens (colors, type, spacing, radii, shadows, control heights) | `design/mkit-tokens.json`, generated from `third_party/mkit/crates/mkit-core/src/theme.rs` |
| mkit full sources (components, theme, specs, book, examples) | `third_party/mkit/` — run `scripts/fetch-mkit.sh` if missing (§2.3) |
| mkit component inventory | §2.4 |
| Dolphin parity checklist | §5 |
| All open work, on every platform, in order | [`backlog.md`](backlog.md) |
| The eight earlier backlogs (reasoning, measurements, completion logs) | [`docs/legacy/xxplorer/`](../docs/legacy/xxplorer/) |
| Research: Explorer features still missing, and utility ideas | `docs/research.md` |
| Milestones and exit criteria | §9 |
| Open risks and spikes | §10; M0 spike results in `spikes/*/RESULTS.md` |

Bootstrap on a fresh checkout: nothing to fetch. In the xcalibur monorepo, mkit comes from its git
pin in the root `Cargo.toml`, and the patched GPUI crate is committed at `vendor/gpui-pre-linux-0.3.5`
(`./scripts/patch-gpui.sh` regenerates it after a GPUI bump). `./scripts/fetch-mkit.sh` is only for
working on mkit itself next to xxplorer.

```bash
just build && just test      # or: cargo build -p xxplorer ... (see justfile)
```

Host the owner develops on: CachyOS (Arch), Linux 7.3, **KDE Plasma on Wayland**, Rust 1.100.1
(edition 2024, pinned in xcalibur's root `rust-toolchain.toml`). That is the target environment for "daily driver"; everything else is secondary.

---

## 1. Product definition

### 1.1 Goal

Replace Dolphin for every task the owner does with a file manager in a normal day, with a Finder
look and feel: browse, preview, open, organise, move data, deal with drives and network shares —
fast enough that the app never feels like the bottleneck, and safe enough that it never loses a
byte.

"Production grade" here means, concretely:

1. **No data loss, ever.** Every destructive operation is either undoable (trash, rename, move,
   copy-overwrite) or confirmed. File operations survive cancellation, app crash and power loss
   without leaving half-written destination files behind under the real name.
2. **It is the system's file manager.** `xdg-open ~/Downloads`, a browser's "Show in folder",
   Plasma's "Open containing folder" and the desktop's double-click on a folder all land in
   xxplorer (§6.1).
3. **It is fast on big folders.** 100k-entry directories open and scroll at frame rate (§8).
4. **It interoperates with KDE.** Same trash, same thumbnail cache, same tags (xattrs), same
   default-application associations, same service menus as Dolphin, so switching back and forth
   costs nothing.
5. **It is maintained like a product:** CI, tests on the operations engine, crash logs, packaged
   for Arch, versioned releases.

### 1.2 Non-goals (v1)

- macOS and Windows builds. The canvas includes a macOS artboard (`design/Mac.dc.html`); keep the
  platform layer behind traits so a port is possible, but nothing in v1 is gated on it.
- Being an `xdg-desktop-portal` FileChooser backend (Plasma's Qt dialog stays).
- A KIO clone. We support the protocols the owner uses (§6.4), not every KIO worker.
- Desktop-icons / wallpaper management (Plasma's desktop containment does that).
- Flatpak as the primary package: a sandboxed file manager is the wrong shape. Native package first.
- Plugin API. Service-menu compatibility (§6.6) is the extension point.

---

## 2. Technology decisions

### 2.1 GPUI + mkit, pinned exactly

The owner's sibling projects have already settled how to depend on GPUI; xxplorer follows the
pattern used by `~/Projects/rstorrent` (mkit consumer on Linux):

```toml
[workspace.dependencies]
# Named `gpui` because GPUI's `Action` derive generates `gpui::` paths.
gpui = { package = "gpui-pre", version = "=0.3.5" }
gpui_platform = { package = "gpui-pre-platform", version = "=0.3.5", features = ["wayland", "x11"] }
mkit = { git = "https://github.com/s4njee/mkit", rev = "7843ec5964d357328c94771c454a4423a7ebf85f", default-features = false, features = [
  # enable only what §2.4 lists as used
] }
```

Rules:

- **Exact (`=`) pins on the whole GPUI family.** Every crate in the graph must resolve to one GPUI
  source or types do not match. mkit pins `gpui-pre =0.3.5` (see
  `third_party/mkit/book/src/appendices/versions.md`); xxplorer must use the same.
- **mkit is pinned by git rev**, and the same rev is checked out in `third_party/mkit` by
  `scripts/fetch-mkit.sh`. Bumping mkit = change both `MKIT_REV` in the script and `rev` in
  `Cargo.toml` in one commit, then re-run the M0 smoke checks.
- For local hacking on mkit, use a `[patch]` to the vendored tree, never commit it:

  ```toml
  # .cargo/config.toml (local only, gitignored)
  [patch."https://github.com/s4njee/mkit"]
  mkit = { path = "third_party/mkit/crates/mkit" }
  mkit-core = { path = "third_party/mkit/crates/mkit-core" }
  ```

- Rust edition 2024, `rust-toolchain.toml` pinned to the toolchain that builds the pinned
  `gpui-pre` (start at 1.98.0, what the host has). mkit's MSRV is 1.92.

### 2.2 Known GPUI facts to respect (learned in sibling projects)

| Fact | Consequence |
|---|---|
| Rows must be `w_full()` inside `uniform_list` | Otherwise list columns collapse. Applies to list and column views. |
| Outbound file drags exist: `.on_drag(v, ..).external_drag_payload(\|v, _, _\| Some(ExternalDragPayload::Files(..)))` | Verified into Dolphin in M0 (`spikes/dnd/RESULTS.md`). Offers only `text/uri-list`; the source isn't told move vs copy. |
| GPUI's clipboard carries only text/images; `ExternalPaths` go out as plain text and file lists from Dolphin read as `None` | File copy/cut/paste uses ext-data-control (`wl-clipboard-rs`), verified both ways with Dolphin (`spikes/dnd/RESULTS.md`). |
| `open_with_system` launches xdg-open without an activation token; `open_url` attaches one | Open files with `cx.open_url(file://…)` (`spikes/activation/RESULTS.md`). |
| gpui-pre 0.3.5 has an AccessKit tree (`.role()`, `.aria_label()`) | Custom chrome sets roles/labels like mkit does. |
| `uniform_list` holds 144 Hz at 100k rows; per-entry `Vec::insert` at 100k drops frames | Apply watcher batches with `xx_core::fs::merge_sorted` (`spikes/big-list/RESULTS.md`). |
| GPUI panics if a hover style is set twice | Build hover styles conditionally; never chain two `.hover()`. |
| Rust 2024 captures argument lifetimes in `impl IntoElement` | Row builders that clone strings need `-> impl IntoElement + use<>`. |
| `request_animation_frame` panics outside render | Spinners/progress animation: `cx.notify()` + `cx.on_next_frame` from render. |
| No letter-spacing in GPUI `TextStyle` | The design does not need tracking; don't add any. |
| Client-side decorations must be requested explicitly | Set `WindowDecorations::Client`, or KWin draws a server title bar above our header bar. The Linux design draws its own window controls (§3.2). |
| mkit's MCP inspector renders headless only through Metal (macOS) | `third_party/mkit/docs/spikes/headless.md`. On Linux, UI evidence comes from GPUI `test-support` tests and manual screenshots, not the inspector. |

### 2.3 mkit sources — where everything is

`third_party/mkit/` is a full git clone of **https://github.com/s4njee/mkit** (public, Apache-2.0)
at rev **`7843ec5964d357328c94771c454a4423a7ebf85f`** (`main`, which has #3–#8 merged; xcalibur pins the same rev in its root
`Cargo.toml`). It is
gitignored from xxplorer's own history; `scripts/fetch-mkit.sh` recreates it on any machine (overridable with
`MKIT_REPO` / `MKIT_REV`).

| Need | Path under `third_party/mkit/` |
|---|---|
| Agent working agreement for mkit itself | `AGENTS.md`, `plan.md` |
| Theme tokens (Rust source of truth) | `crates/mkit-core/src/theme.rs` — `SHADCN_DARK`, `SHADCN_LIGHT`, `DARK`, `LIGHT`, `HIGH_CONTRAST`; `set_theme(cx, …)` |
| Theme file loading, contrast, focus, reduced motion, overlay, a11y helpers | `crates/mkit-core/src/{theme_file,contrast,focus,reduced_motion,overlay,a11y}.rs` |
| Component implementations | `crates/mkit/src/generated/<component>.rs` |
| Component specs (states, events, keyboard, a11y, tokens) | `registry/<component>/spec.md`; index `registry/registry.json` |
| Design language | `book/src/theming/design-language.md`, `book/src/theming/subcompact.md` |
| GPUI how-tos (state, async, text input, custom rendering, testing) | `book/src/{state,async,text-input,custom-rendering,testing,interaction,elements}/` |
| Platform deps / install | `book/src/install.md` |
| Version and upgrade policy | `book/src/appendices/versions.md` |
| Real consumer app to copy structure from | `apps/aria2-sample/` (README lists release gaps), `apps/gallery/` |
| Test harness | `crates/mkit-harness/` |
| Component audit notes | `docs/E*_*.md` |

A second, **diverged, non-git** copy exists only on the owner's machine at
`~/Projects/mk7s/site/mkit` (files dated up to 2026-10-14; ~110 files differ, it lacks the
Subcompact merge but has extra book drafts/images). Treat GitHub as canonical; consult that copy
only if a component behaves differently from its book chapter, and never depend on it from Cargo.

### 2.4 mkit component inventory and what xxplorer uses

All 66 registry components are `implementation_in_progress` at the pinned rev — expect gaps and
budget fixes upstream (send them as mkit PRs, not forks in this repo).

| xxplorer surface | mkit component(s) (`registry/<name>`) |
|---|---|
| Sidebar (Places/Devices/Network/Tags) | `sidebar`, `disclosure`, `progress` (disk usage bar), `badge` |
| Header bar | `toolbar`, `icon-button`, `segmented-control` (view switcher), `breadcrumbs`, `search-field`, `key-hint`, `tooltip` |
| Tabs | Workspace tab strip on mkit tokens (pinned `tabs` lacks close and drag hooks) |
| List (details) view | custom `uniform_list` (mkit `data-table` is not virtualized at the pin — spike 4/6); `scroll-area` |
| Icon view | custom `uniform_list` of tile rows (measured at 144 Hz in spike 4) |
| Column view | `virtual-list` ×N inside `scroll-area`, `split-pane` for preview |
| Split view (F3), preview/inspector pane | `split-pane` |
| Tree in sidebar / folders panel | `tree` |
| Context menu | `context-menu` (with `key-hint`) |
| "More options" / Open With / Sort menus | `dropdown-menu`, `menu-bar` (if a menubar mode is added) |
| Rename / new folder / connect-to-server / conflict dialogs | `dialog`, `text-field`, `form-layout`, `radio-group`, `checkbox`, `button` |
| Properties window | `sheet` or `dialog`, `tabs`, `property-inspector`, `tag-input`, `select` |
| File-operation progress | `toast`, `progress`, `inline-alert`, `status-bar` |
| Command palette (Ctrl+K / Ctrl+Shift+P) | `command-palette` |
| Keyboard shortcut settings | `shortcut-editor` |
| Empty folders / search with no results | `empty-state` |
| Settings | `switch`, `select`, `slider`, `form-layout`, `tabs` |

Not in mkit, xxplorer builds itself: file/folder icon rendering, thumbnail tiles, rubber-band
selection, the Quick Look overlay, the drag-and-drop layer, the embedded terminal.

---

## 3. Design specification

### 3.1 Sources

The design canvas is the owner's private claude.ai artifact
`https://claude.ai/artifact/Arosce3M8XskKThzy4QxAv` ("File browser — Linux first, then macOS (Rust +
GPUI, mkit)"). Its content is checked in, so no agent needs access to claude.ai:

| File | Artboard |
|---|---|
| `design/Main.dc.html` | Linux · list, icon and column views (interactive; the `view` state switches) |
| `design/ContextMenu.dc.html` | Linux · icon view with the item context menu open |
| `design/Mac.dc.html` | macOS · column view with preview (reference for the preview pane; port target later) |
| `design/canvas.json` | Canvas index (frame sizes 1280×800) |
| `design/mkit-tokens.json` | mkit tokens for all five themes |

The `.dc.html` files are HTML mockups with inline styles; open them in a browser to view (they
reference `./support.js` from the canvas runtime, which is not checked in — the markup and the
inline styles are what matter). **Inline styles are the spec**: every number below comes from them.

### 3.2 Linux layout (default theme: mkit `SHADCN_DARK`)

Window: no server decorations; content is a horizontal split of **Sidebar | Main**.

**Sidebar** — 220 px default (resizable 180–360), `surface` #171717, 1 px `border` #404040 on the right,
8 px horizontal padding.
- Top row 48 px: app title "Files" (14/600) + icon buttons 28×28 r6: *New tab (Ctrl+T)*, *Hide
  sidebar (F9)*.
- Section labels 12 px `text-muted` #a3a3a3, padding 8/8/4 (16 top after the first).
- **Places:** Recent, Home, Desktop, Documents, Downloads, Pictures, Videos, (user bookmarks, e.g.
  Projects), Trash. Rows 32 px, 8 px gap icon→label, radius 4, icons 16 px stroke 2 in `text-muted`.
- **Active row:** fill `muted` #272727, weight 500, a 2 px inset left bar in `text` #fafafa, icon in
  `text` colour.
- **Devices:** each volume is two lines, its name and a 4 px pill usage bar (track `muted`, fill
  `text-muted`); the design's "412 GB free of 1 TB" caption is left out (§11, 2026-12-14). Removable volumes get a trailing eject icon (14 px).
- **Network:** saved hosts (e.g. "mars"), then "Connect to server…" in `text-muted`.
- Tags section (from the macOS board, also wanted on Linux): 10 px colour dot + name.

**Header bar** — min 48 px, padding 6/8/6/12, bottom border `border`; wraps on narrow widths.
- Back / Forward icon buttons 32×32 r6 (disabled = `disabled` colour, no hover).
- **Breadcrumb** (flex 1): segments are 28 px buttons, padding 0 8, r4; first segment has a home
  icon; separators are 14 px chevrons in `disabled`; current segment weight 600 `aria-current`.
  Clicking empty breadcrumb space or Ctrl+L turns it into an editable path field (Dolphin parity).
- **View switcher:** segmented control, track `muted` r6 padding 2, segments 32×28 r4; selected
  segment `background` #0a0a0a + `shadow-small`. List (Ctrl+1), Icons (Ctrl+2), Columns (Ctrl+3).
- **Search field:** 220×32, r6, `input-border` #2e2e2e, `background` fill, `shadow-small`, leading
  14 px magnifier, placeholder "Search <folder>", trailing "Ctrl+F" key hint.
- "More options" 32×32 (ellipsis) → dropdown with sort, show hidden, view options, settings.
- Window controls: separated by a 1 px left border + 8 px padding; three 24 px circles in `muted`
  with 14 px glyphs: Minimize, Maximize, Close. Header bar background is the window drag area;
  double-click maximizes.

**List view** — padding 4/8; table min-width 620.
- Header row 32 px, 12 px `text-muted`, bottom border; columns `Name (1fr) | Date modified 190 |
  Size 96 (right-aligned) | Kind 150`, gap 12, padding 0 12. Active sort column in `text` 500 with
  chevron.
- Rows 32 px, r4, padding 0 12; name cell = 16 px kind icon + ellipsized name. Folder icon
  `#60a5fa`; file icons in `text-muted` by kind (code, document, image, video, archive, generic).
- Size column: Geist Mono 12 px, `tabular-nums`; folders show "—" (or item count, setting).
- **Selected row:** `muted` fill + 2 px inset left bar + weight 500. Multi-select uses the same.
- Columns are user-configurable (add Created, Accessed, Permissions, Owner, Group, Path, Tags,
  Extension, Dimensions, Duration…), resizable, reorderable, persisted per folder or globally.

**Icon view** — padding 16; grid `repeat(auto-fill, minmax(112px, 1fr))`, gap 8.
- Tile: padding 10/6, r6, column: 64 px icon area, name (one line, ellipsized; full name on
  hover/selection), 12 px meta ("14 items" / "1.2 KB").
- Folder: 60 px filled folder glyph, fill `#3b82f6`, stroke `#60a5fa`.
- File: 44×56 page shape (radius 4/12/4/4), `elevated-surface` #262626, 1 px `border`, extension
  label in Geist Mono 10/500 at the bottom (e.g. TOML, MD, MP4). Replaced by a thumbnail when one
  exists (§6.3).
- **Selected tile:** `muted` fill + 1 px inset `border` ring; the name becomes a pill in inverse
  colours (`text` bg, `surface` text, 500).
- Zoom slider / Ctrl+wheel changes tile size (icon 32 → 256 px).

**Column view** — horizontal scroller of fixed-width columns (first 210, then 240 each; resizable),
each with 1 px right border, padding 4, rows 32 px with trailing chevron for folders. The path
chain stays highlighted in `elevated-surface`/`muted`; the focused column's selection uses the
active style. The last pane is the **Preview** (flex ≥280 px): large icon/thumbnail (112 px folder or
84×108 page), name 16/600, "Kind · meta", a definition list (`Kind, Size, Modified, Where,
Permissions`, labels 96 px `text-muted`, values 12 px, mono for size/path/permissions), then
actions: **Open** (primary: `accent` fill, `accent-text`) and **Open in terminal** (secondary
`elevated-surface`).

**Status / path bar** — 28 px, `surface`, top border, 12 px `text-muted`. Left: the path in Geist
Mono as `/ › home › sanjee › Projects` (last segment `text`; segments clickable). Right: "10 items,
1 selected (hearth) · 412 GB free". Shows operation progress inline when jobs run.

**Context menu** (`design/ContextMenu.dc.html`) — 260 px wide, padding 4, `surface`, 1 px
`subtle-border` #2e2e2e, r6, `shadow-medium`. Items with leading icon and right-aligned key hint:

```
Open                      Enter
Open with                 ▸
Open in terminal
──────────
Cut                       Ctrl+X
Copy                      Ctrl+C
Copy path                 Shift+Ctrl+C
Rename…                   F2
──────────
Compress…
(Extract / Add tag ▸ — second item in this group; icon-only in the mock, label to confirm)
Properties                Alt+Enter
──────────
Move to trash             Delete        (danger colour)
```

Plus service-menu actions (§6.6) in an "Actions" submenu, and a background (empty-space) context
menu: New folder (Shift+Ctrl+N), New file ▸ (templates), Paste, Select all, Show hidden, Sort by ▸,
View ▸, Open in terminal, Properties.

### 3.3 Typography, theme, motion

- Fonts: **Geist** (UI) and **Geist Mono** (sizes, paths, permissions), bundled as assets (OFL) and
  registered at startup; fall back to system sans/mono.
- Type scale from `design/mkit-tokens.json`: caption 12/400, body 14/400 (line 20), body-emphasis
  14/500, heading-small 16/600, heading 20/600.
- Themes: all five mkit themes selectable; default **follow system**: `SHADCN_DARK` / `SHADCN_LIGHT`
  chosen from the `org.freedesktop.appearance color-scheme` setting via xdg-desktop-portal, live.
  `HIGH_CONTRAST` available. Never hard-code chrome colours: read the mkit theme `Global`.
- Focus ring: 3 px `focus` at 50% opacity (opaque in high contrast). Every interactive element is
  keyboard reachable.
- Motion: none needed beyond hover/press fills; respect mkit `reduced_motion`.
- HiDPI: fractional scaling on KWin (1.25/1.5/2.0) must render crisply — verify in M0.

---

## 4. Architecture

### 4.1 Workspace layout

```
xxplorer/
  Cargo.toml                 workspace, exact pins (§2.1)
  rust-toolchain.toml
  plan.md  AGENTS.md  CLAUDE.md
  design/                    design source of truth (§3.1)
  scripts/fetch-mkit.sh      vendors mkit sources (§2.3)
  scripts/install-local.sh   user install; --default makes xxplorer the file manager
  scripts/e2e/               end-to-end checks on a private D-Bus session (M1+)
  third_party/mkit/          mkit clone (gitignored)
  assets/                    fonts, fallback icons, .desktop, D-Bus service, metainfo
  crates/
    xx-core/       paths, Entry/Metadata model, sort keys (natural sort), selection model, errors
    xx-vfs/        Vfs trait + backends: local, trash, recent, search, archive, sftp, smb
    xx-ops/        file-operation job engine (copy/move/delete/trash/rename/link/chmod/extract)
    xx-watch/      directory watching (inotify) with debounce and coalescing
    xx-desktop/    shared-mime-info, icon themes, .desktop entries, mimeapps.list, launching,
                   service menus, templates, XDG user dirs, recently-used
    xx-thumb/      freedesktop thumbnail cache + generators
    xx-preview/    Quick Look readers: SQLite, JSON/YAML/TOML trees, CSV, hex, 3D models, explained units
    xx-index/      sqlite: tags, per-folder view state, frecency, search cache
    xx-sys/        D-Bus: udisks2, FileManager1 service, portal settings, polkit helper client,
                   statvfs, mount table
    xx-du/         disk usage: parallel scanner, node arena, ncdu JSON (plan-ncdu.md)
    xx-ui/         GPUI views: window, sidebar, header, views (list/icon/column), panes, dialogs
    xxplorer/      binary: arg parsing, single instance, app bootstrap
  xtask/           packaging, icon/asset generation, benchmarks
```

Dependency direction: `xx-ui → (xx-ops, xx-vfs, xx-desktop, xx-thumb, xx-preview, xx-index, xx-sys)
→ xx-core`. **Only `xx-ui` and `xxplorer` depend on GPUI/mkit**; every other crate is testable
headless and has no UI types.

### 4.2 Threading and async

- GPUI foreground thread owns all UI state (`Entity<T>` per window, tab, pane, view).
- Filesystem I/O never runs on the foreground thread. Directory listing, stat, hashing, thumbnail
  generation run on a dedicated **blocking I/O pool** (bounded, e.g. `num_cpus.min(8)`), results
  posted back via GPUI's background executor / channels in batches (≤1 notify per frame).
- D-Bus (`zbus`) runs on its own async executor thread.
- Network backends (`russh`/`russh-sftp`) need tokio: one tokio runtime on a side thread, used
  only by `xx-vfs` network backends.
- Cancellation: every listing/job carries a `CancellationToken`; navigating away cancels the old
  listing immediately.

### 4.3 Directory model

- `DirectoryModel` per open location: entries in a `Vec<Entry>` + index for sort, filter and
  selection; selection is by stable `EntryId` (inode+dev for local, path hash for others), so
  re-sorts and watch updates never lose selection.
- Listing: `getdents64` via `rustix` + `statx` (with `AT_STATX_DONT_SYNC`), streamed in chunks of
  ~2k; the view renders the first chunk before the listing completes.
- Lazy fields: MIME by extension immediately, content sniffing (`shared-mime-info` magic) and
  folder item counts deferred and only for visible rows.
- Sorting: natural, case-insensitive, locale-aware (`icu_collator`), folders first (setting),
  stable; sort keys precomputed once per entry.
- Hidden files: dotfiles + names listed in a folder's `.hidden` file (freedesktop/GNOME convention,
  also honoured by Dolphin).

### 4.4 Watching

`inotify` via the `notify` crate (no polling backend on local fs), per visible directory only
(including every column in column view), events coalesced at 50 ms and applied as diffs to the
model. Fallback to periodic refresh on network/FUSE mounts where inotify is unreliable. Handle
`IN_Q_OVERFLOW` with a full re-list.

### 4.5 Configuration and state

- Settings: `~/.config/xxplorer/config.toml` (human-editable, hot-reloaded).
- Keymap: `~/.config/xxplorer/keymap.toml`; ships **Dolphin** (default) and **Finder** presets.
- State: `~/.local/state/xxplorer/` — `state.sqlite` (per-folder view mode/sort/columns/zoom,
  window/tab session, sidebar bookmarks, frecency), `jobs/` (operations journal), `logs/`.
- Sidebar bookmarks read/write `~/.local/share/user-places.xbel` (the KDE places file Dolphin uses)
  so Places stay in sync with Dolphin and KDE file dialogs. GTK bookmarks
  (`~/.config/gtk-3.0/bookmarks`) imported read-only.

---

## 5. Dolphin parity checklist (the daily-driver gate)

Everything marked **v1** must work before M7's "switch the default" step. Milestone in brackets.

| Area | Feature | Target |
|---|---|---|
| Navigation | Back/forward/up (Alt+Left/Right/Up), history menu on long-press | v1 [M1] |
| | Breadcrumb + editable location bar (Ctrl+L), path autocompletion, `~` expansion | v1 [M1] |
| | Tabs (Ctrl+T/W, Ctrl+Tab, reorder, middle-click folder → new tab), session restore | v1 [M3] |
| | Split view (F3), operations between panes (F5 copy / F6 move to other pane) | v1 [M3] |
| | Places sidebar with user bookmarks (`user-places.xbel`), drag folders into it | v1 [M1] |
| | Folders tree panel (F7) | done 2026-12-03 (the sidebar switches to it; §11) |
| Views | Icons / Details (list) / Columns; Compact view → covered by small icon size | v1 [M2] |
| | Per-folder or global view properties, sort by any column, folders first | v1 [M2] |
| | Show hidden (Ctrl+H / Alt+.), `.hidden` support | v1 [M1] |
| | Zoom (Ctrl+wheel, Ctrl+=/−), configurable columns | v1 [M2] |
| | Expandable folders in details view (tree rows) | later [M8] |
| | Group by (kind, date, size) | later [M8] |
| Selection | Click, Ctrl/Shift click, rubber band, Ctrl+A, invert selection, type-ahead find | v1 [M2] |
| | Select by pattern (Ctrl+S → filter by glob) | later [M8] |
| Preview | Thumbnails (images, video, PDF, fonts, folders preview) | v1 [M5] |
| | Information/preview pane (F11) — the column-view preview and macOS inspector | v1 [M5] |
| | Quick Look overlay on Space | v1 [M5] |
| File ops | Copy/cut/paste, drag-and-drop within app, rename (F2), batch rename | v1 [M4] |
| | Trash (Del), permanent delete (Shift+Del, confirmed), restore from trash, empty trash | v1 [M4] |
| | Undo (Ctrl+Z) for rename/move/copy/trash/new folder | v1 [M4] |
| | Conflict dialog (overwrite / skip / rename / merge folders / apply to all) | v1 [M4] |
| | Progress UI with pause/cancel, queueing, notifications on completion | v1 [M4] |
| | Create new folder/file, templates (`~/Templates`, `xdg-user-dir TEMPLATES`) | v1 [M4] |
| | Create symlink, "Duplicate here" | v1 [M4] |
| | Compress / extract (zip, tar.*, 7z read) | v1 [M6] |
| | Root actions via polkit (like `kio-admin`) | later [M8] |
| Interop | Clipboard file copy/cut with KDE/GTK apps (paste into Dolphin, Gwenview, browsers) | v1 [M4] |
| | Drag files **out** to other apps (browser upload, email, Kate) | v1 [M4] — top risk §10 |
| | Drop files **in** from other apps | v1 [M4] |
| | Open / Open with / set default app (mimeapps.list) | v1 [M1] |
| | Service menus (`kio/servicemenus/*.desktop`) in context menu | v1 [M6] |
| | `org.freedesktop.FileManager1` D-Bus (Show in folder) | v1 [M1] |
| | Open terminal here (F4 in Dolphin = embedded; Shift+F4 = external) | external v1 [M1], embedded later [M8] |
| Devices | Mount/unmount/eject removable drives (udisks2), usage bars, auto-show new drives | v1 [M6] |
| | Encrypted volumes (LUKS unlock prompt via udisks2) | v1 [M6] |
| | Phones: iPhone over USB and Wi-Fi, Android over MTP and KDE Connect | later (PH0–PH16 in `backlog.md`) |
| Network | SFTP (`sftp://`), SMB (`smb://`), saved hosts, "Connect to server…" | v1 [M6] |
| | Show existing FUSE/gvfs/kio-fuse/rclone mounts as network places | v1 [M6] |
| Search | Filter as you type in current folder | v1 [M2] |
| | Recursive name search, content search, filters (type, date, size) | v1 [M7] |
| | Baloo index query when available | done 2026-12-04 [M8] (§11) |
| | plocate index for name search when available | done 2026-12-04 [M8] (§11) |
| Metadata | Properties dialog: general, permissions (chmod/chown), checksums, open-with, folder size | v1 [M6] |
| | Tags (`user.xdg.tags` xattr, Dolphin/Baloo compatible), tag sidebar, tag colours | v1 [M7] |
| | Comments / ratings (`user.xdg.comment`, `user.baloo.rating`) | later [M8] |
| Recents | Recent files/locations (`recently-used.xbel` + KDE activity stats if present) | v1 [M7] |
| System | Single instance, `--new-window`, `xxplorer <path|uri>`, `--select <file>` | v1 [M1] |
| | Free space in status bar, item counts, selection size | v1 [M1] |
| | Keyboard shortcut editor, Dolphin + Finder keymap presets | v1 [M7] |

---

## 6. Subsystem designs

### 6.1 Becoming the system file manager

- Ship `xxplorer.desktop` with `MimeType=inode/directory;` and `Categories=System;FileTools;FileManager;`.
- Implement the **`org.freedesktop.FileManager1`** D-Bus interface (`ShowFolders`, `ShowItems`,
  `ShowItemProperties`) on the session bus with a D-Bus activation file
  (`/usr/share/dbus-1/services/org.freedesktop.FileManager1.xxplorer.service`). Browsers and Plasma
  call this for "Show in folder". Dolphin also claims this name: when xxplorer is the default,
  take the name with `ReplaceExisting` and document that Dolphin should not be running with
  `--daemon`.
- Single instance: a private D-Bus name `dev.xxplorer.Xxplorer`; second launches forward args
  (open tab / new window / select item) and exit.
- "Set as default" in settings writes `inode/directory=xxplorer.desktop` to
  `~/.config/mimeapps.list` (what Plasma's System Settings → Default Applications → File manager
  also does — confirm in M1 whether Plasma 6 writes anything else), and tells the user exactly
  which file and key changed.

### 6.2 MIME, icons, applications

- MIME: freedesktop **shared-mime-info** database (globs2, magic, subclasses, aliases) — use the
  `xdg-mime` crate or a small in-house reader of `/usr/share/mime/mime.cache`; glob first,
  magic for unknown/ambiguous, cached by (dev, inode, mtime).
- Icons: the design draws its own line icons for chrome and the kind icons in §3.2. For **file kinds
  beyond the design's six**, support the freedesktop **icon theme** (follow `kdeglobals [Icons]
  Theme`, typically Breeze; inherits chain to hicolor) as a setting: "Icon style: xxplorer
  (monochrome, matches design) | System theme (Breeze/Papirus)". Default: xxplorer style.
  SVG icons rasterised with `resvg` and cached per size/scale. Four bundled colour sets sit
  between them (Line | Flat paper | Soft 3D | Sonoma | Graphite | System theme; §11, 2026-11-30 kind icons
  and 2026-12-03 Sonoma and Graphite).
- Applications: parse `.desktop` files (`freedesktop-desktop-entry` crate) from XDG data dirs;
  default and "Open with" lists from the `mimeapps.list` cascade (`~/.config`,
  `$XDG_CONFIG_DIRS`, `/usr/share/applications`), including `kde-mimeapps.list`.
- Launching: expand `Exec` field codes correctly (`%f %F %u %U %i %c %k`), honour `Terminal=true`
  (use the configured terminal, default Konsole from `kdeglobals`), `Path=`, `DBusActivatable=`.
  Launch each app in its own **systemd user scope** (`app-<id>-<random>.scope` via
  `org.freedesktop.systemd1` StartTransientUnit) like Plasma does, so apps are not children of the
  file manager and survive it. Executables and scripts: ask "Run / Open / Cancel" (configurable).
- Activation token (M0 spike 5): default-app opens go through `cx.open_url(file://…)`, which
  carries GPUI's token. "Open with" / `.desktop` launches request a token on a side Wayland
  connection and set `XDG_ACTIVATION_TOKEN`; KWin honoured it at the default focus-stealing level.
  If stricter levels reject it, expose `Window::request_activation_token` in gpui-pre (upstream).

### 6.3 Thumbnails

- Cache: freedesktop **Thumbnail Managing Standard** (`~/.cache/thumbnails/{normal,large,x-large,
  xx-large}`, MD5 of URI, PNG with `Thumb::URI`/`Thumb::MTime`, `fail/xxplorer/` for failures).
  Dolphin (KIO) uses the same cache, so thumbnails are shared both ways.
- Generators, in-process first: images via `image` + `zune-jpeg`, with EXIF orientation; SVG via
  `resvg`; fonts via `ab_glyph`/`swash`; folder previews (2×2 of children). Out-of-process: video
  via `ffmpegthumbnailer` if installed, PDF via `pdftoppm` (poppler) if installed, and any
  `/usr/share/thumbnailers/*.thumbnailer` entries (sandboxed with a timeout and a 512 MB rlimit).
  Decoders for untrusted files run **out of process** (a `xxplorer-thumbnailer` helper binary) so a
  malicious image cannot crash or own the UI process.
- Scheduling: only visible + one screen of lookahead; prioritise by viewport distance; cancel on
  scroll-away; max file size setting (default 100 MB); off for network mounts by default.
- GPUI: upload as `RenderImage`; LRU of decoded textures bounded by bytes (default 256 MB).

### 6.4 Virtual file system

`Vfs` trait (async, cancellable): `list`, `stat`, `open_read`, `open_write`, `mkdir`, `rename`,
`remove`, `set_permissions`, `set_times`, `xattrs`, `statvfs`, `watch` (optional). URI scheme →
backend:

| Scheme | Backend | Notes |
|---|---|---|
| `file:` | local | `rustix`; `statx`; `copy_file_range`/`FICLONE` reflinks; xattrs/ACLs |
| `trash:` | freedesktop Trash spec | `$XDG_DATA_HOME/Trash` + per-volume `$topdir/.Trash-$uid`; `info/*.trashinfo`; `directorysizes`; restore; KDE uses the same layout |
| `recent:` | recently-used | `~/.local/share/recently-used.xbel` + KActivities stats DB if present (read-only) |
| `search:` | search results as a virtual folder | §6.8 |
| `archive:` | browse inside zip/tar.*/7z read-only | `zip`, `tar` + `zstd`/`lzma-rust2`/`flate2`/`bzip2`, `sevenz-rust2` |
| `sftp:` | native read-only FUSE bridge | `russh` + `russh-sftp`, SSH agent, `~/.ssh/config` host aliases, host-key verification dialog |
| `smb:` | GIO with GVfs SMB and FUSE | Loopback Samba verified. Confirm the backend on `mars`. |

Existing mounts under `/run/user/$UID/gvfs`, `/run/user/$UID/kio-fuse-*`, `/run/media/$USER`,
`/mnt`, and `fuse.*` types in `/proc/self/mountinfo` appear in Devices/Network automatically.

### 6.5 File-operation engine (`xx-ops`) — the part that must never be wrong

- Jobs: Copy, Move, Trash, Delete, Rename, BatchRename, MakeDir, MakeFile(template), Link,
  Chmod/Chown (recursive), Extract, Compress, EmptyTrash, Restore.
- **Planning phase** walks the source (counting bytes/files, detecting conflicts, cross-device,
  permissions, free space) before the first write; UI shows "Preparing…" with live counts.
- **Copy strategy:** same fs → try `FICLONE` reflink (btrfs/xfs, CachyOS defaults are often btrfs),
  then `copy_file_range`, then buffered copy (1–8 MB adaptive). Write to `.<name>.xxpart-<id>` in the
  destination dir, `fsync` the file, `renameat2(RENAME_NOREPLACE)` into place, then `fsync` the dir.
  Preserve mode, mtime/atime (`utimensat`), xattrs (incl. tags), ACLs, sparse holes
  (`SEEK_DATA/SEEK_HOLE`), symlinks as symlinks (setting to follow).
- **Move:** same device → `renameat2`; cross-device → copy + verify size + delete source per file.
- **Conflicts:** ask per conflict (Overwrite / Skip / Keep both "name (2).ext" / Merge for folders /
  Compare / Apply to all), shown with both files' size, date and thumbnails; overwrite goes through
  the temp-file + rename path, so the old file exists until the new one is complete.
- **Journal:** each job appends to `~/.local/state/xxplorer/jobs/<id>.jsonl` (planned items, done
  items). On startup, unfinished jobs are listed with "Resume / Discard partial files". Stale
  `.xxpart-*` files from crashed jobs are cleaned only via that prompt.
- **Undo stack:** inverse operations recorded per completed job (rename back, move back, restore
  from trash, delete created copy/folder). Permanent delete and overwrite are not undoable and say
  so before running.
- **Queue:** jobs on the same physical device run serially by default (setting: parallel), jobs on
  different devices in parallel. Pause/resume/cancel per job. Throughput + ETA smoothed over 3 s.
- Errors: per-item error list with Retry / Skip / Skip all of this type; never abort the whole job
  on one EACCES without asking.
- Tested against a real filesystem in tempdirs (tmpfs + a loopback btrfs image in CI) with
  property tests and fault injection (ENOSPC, EIO, EACCES, cancellation at random points, kill -9
  mid-job then resume).

### 6.6 Clipboard, drag and drop, service menus

- **Clipboard (file copy/cut):** offer `text/uri-list`, `x-special/gnome-copied-files`
  (`copy\n`/`cut\n` + URIs), `application/x-kde-cutselection` (`1` for cut), and `text/plain`
  (paths). Read the same on paste (Dolphin offers `text/uri-list` + `application/x-kde4-urilist`).
  GPUI's clipboard API is text/image only, so this uses `wl-clipboard-rs` on KWin's
  `ext-data-control` — **verified in M0** (copy, cut→move, and reading Dolphin's copy). Fallback
  for compositors without data-control: patch gpui-pre's Wayland clipboard (upstream-able).
- **Drag in:** `.on_drop::<ExternalPaths>` receives Dolphin drops on KWin — **verified in M0**.
- **Drag out:** gpui-pre 0.3.5 promotes an internal drag to a native `wl_data_source`
  (`text/uri-list`, Copy|Move) via `.external_drag_payload(..)` — **verified into Dolphin in M0**.
  Gaps: no `application/x-kde4-urilist`, and the source isn't told whether the target moved the
  files, so we rely on the watcher to refresh.
- **Internal DnD:** GPUI drag/drop between views, tabs, sidebar and split panes; modifiers: Shift =
  move, Ctrl = copy, Ctrl+Shift = link, none = move same device / copy cross device (Dolphin asks
  via a drop menu — offer "Ask" as a setting, default Dolphin-style menu).
- **Service menus:** read `~/.local/share/kio/servicemenus/*.desktop`,
  `/usr/share/kio/servicemenus/*.desktop` (and legacy `kservices5/ServiceMenus`): `Type=Service`,
  `X-KDE-ServiceTypes=KonqPopupMenu/Plugin`, `MimeType=`, `Actions=`, `X-KDE-Submenu`,
  `X-KDE-Priority`, `X-KDE-MinNumberOfUrls`/`Max…`, `X-KDE-Protocols`, `X-KDE-RequiredNumberOfUrls`.
  User service menus outside system dirs must be executable (KDE's rule) before they show.

### 6.7 Devices (`xx-sys`)

- `udisks2` over D-Bus (`zbus`): enumerate block devices and filesystems, hide system partitions
  per `HintIgnore`/`HintSystem`, mount/unmount/power-off, unlock LUKS (passphrase dialog — the user
  types it into our dialog, it goes straight to udisks2, never logged or stored), react to
  add/remove signals.
- Free space via `statvfs`, refreshed on mount changes and every 10 s for visible volumes.
- "Eject" = unmount all filesystems of the drive then `PowerOff`; on "target is busy", show which
  processes hold it (scan `/proc/*/fd`, as far as permissions allow) with a retry.

### 6.8 Search

- **Filter** (Ctrl+F in the header search field, or type-to-filter setting): instant, current
  folder, fuzzy or substring (setting), matches highlighted.
- **Search** (Enter in the field or Ctrl+Shift+F): recursive from current folder, streaming
  results into a `search:` virtual folder in a list view with a Path column. Uses the `ignore`
  crate's parallel walker (respect .gitignore = toggle, default off), name glob/regex/fuzzy,
  content search with `grep-searcher` (binary detection, size cap), filters for kind/date/size.
- Saved searches appear in the sidebar (Finder "Smart folders").
- Baloo: if `baloosearch6` exists, offer "Use desktop index" for whole-home searches (M8).
- plocate (M8): if `plocate` exists and its database is readable, name-only searches (no content
  term) can use it as a second index backend, for users who run plocate instead of Baloo. Query
  `plocate -0 -i -- <term>` (NUL-separated raw bytes, kept as `OsString`), keep hits under the
  search root and apply the name glob/regex/fuzzy and the kind/date/size filters ourselves. The
  database is only as fresh as the last `updatedb` (daily timer by default), so `lstat` every hit
  and drop the missing ones, and show the database's age next to "Use desktop index". Results
  are marked "from index" and the user can rerun the search as a live walk. Paths `updatedb`
  prunes (network mounts and the like, per `/etc/updatedb.conf`) are not searched this way.
  Backend choice is a setting: Auto (Baloo, then plocate, then walk), Baloo, plocate, Walk only.
- Built 2026-12-04 (§11): `xx_search::index`, `[search] index`, Settings ▸ "Search with", and
  "Search live" in the status bar.

### 6.9 Tags and metadata

- Tags stored as `user.xdg.tags` xattr (comma-separated), exactly what Dolphin/Baloo use, so tags
  round-trip. Colours/order for tags live in `state.sqlite`.
- Tag sidebar entries need a reverse index: `xx-index` keeps `(tag → paths)` updated on every write
  xxplorer does plus a low-priority background crawl of `$HOME` (configurable roots, honours
  `.nomedia`/excludes); if Baloo is running, prefer `tags:/` results from it.
- Tags are lost by tools that don't copy xattrs; the properties dialog shows tags so users can see.

### 6.10 Preview pane and Quick Look

Pane (F11 or the column-view last column) and overlay (Space, arrow keys move selection, Esc
closes): image (zoom/pan, EXIF summary), text/code (first 256 KB, syntax highlight via `syntect` or
tree-sitter grammars, Geist Mono), Markdown rendered, PDF first pages (poppler helper), audio/video
metadata via `lofty`/`ffprobe` + thumbnail, fonts (sample text), archives (entry list),
directories (item count, size computed on demand). All renderers have size limits and run off the
UI thread; decoders for untrusted content go through the helper process (§6.3).

Since 2026-12-04 (§11) also: SQLite tables and rows, JSON/YAML/TOML trees, CSV/TSV tables, hex for
other binaries, font waterfalls, STL/OBJ/glTF models turned with the mouse, and `.desktop` and
systemd units explained in words, read by the headless `xx-preview` crate.

### 6.11 Embedded terminal (later)

F4 panel using `alacritty_terminal` for the VT state machine and a GPUI renderer (Zed's terminal
crate is a reference). The panel follows the current folder (`cd` on navigation when the shell is
idle). v1 only ships "Open in terminal" (launch Konsole/configured terminal with the cwd).

---

## 7. Keyboard (Dolphin preset — default)

| Action | Keys |
|---|---|
| Views: list / icons / columns | Ctrl+1 / Ctrl+2 / Ctrl+3 (as in the design) |
| Back / Forward / Up / Home | Alt+Left / Alt+Right / Alt+Up / Alt+Home |
| Location bar | Ctrl+L (also F6 outside the focused split listing) |
| Filter / Search | Ctrl+F (design) / Ctrl+Shift+F |
| New tab / close tab / next or previous tab | Ctrl+T / Ctrl+W / Ctrl+Tab or Ctrl+Shift+Tab |
| New window / quit all windows | Ctrl+N / Ctrl+Q |
| Split view / focus other pane | F3 / Ctrl+F3 |
| Copy or move to the other pane | F5 / F6 while a split listing has focus |
| Hide sidebar | F9 (design) |
| Preview pane / Quick Look | F11 / Space |
| Show hidden | Ctrl+H, Alt+. |
| Rename / batch rename | F2 (multi-selection opens batch rename) |
| New folder | Shift+Ctrl+N |
| Copy / Cut / Paste / Copy path | Ctrl+C / Ctrl+X / Ctrl+V / Shift+Ctrl+C (design) |
| Trash / delete permanently | Delete / Shift+Delete |
| Undo / redo | Ctrl+Z / Ctrl+Shift+Z |
| Properties | Alt+Enter (design) |
| Open / open in new tab | Enter / Ctrl+Enter (and middle-click) |
| Open terminal here | Shift+F4 |
| Zoom | Ctrl+= / Ctrl+− / Ctrl+0 |
| Command palette | Ctrl+K |

Finder preset maps Cmd-style bindings onto Super/Ctrl: Space = Quick Look, Enter = rename (Finder)
vs open (Dolphin) is the main conflict — preset decides. All bindings are GPUI actions in a
`key_context`, rebindable through the keymap file and the `shortcut-editor` UI.

---

## 8. Quality bars

### 8.1 Performance budgets (release build, owner's machine, measured in CI benchmarks where possible)

| Metric | Budget |
|---|---|
| Cold start to first painted folder (`~`) | < 200 ms |
| Warm launch via single-instance (new window) | < 80 ms |
| Open folder with 1k entries (first paint) | < 30 ms |
| Open folder with 100k entries (first paint / fully sorted) | < 100 ms / < 800 ms |
| Scroll / resize in any view | 120 fps-capable (no frame > 8 ms on the UI thread) |
| Selection change → preview pane updated (text file) | < 50 ms |
| Idle CPU | ~0% (no timers when nothing changes) |
| Memory, one window at `~` | < 120 MB RSS |
| Local copy throughput | within 5% of `cp --reflink=auto` |

On a Mac with Apple silicon (MAC-T5), `scripts/mac/budgets.py` measures these and fails if one is
over. It takes the best of three runs. Measured on an M1 Max on 2026-12-23 while other builds kept
the Mac busy (load average about 50 on 10 cores), so there is room on a quiet one:

| Metric | Budget | Measured |
|---|---|---|
| Launch to a folder of 200 items, files already cached | < 400 ms | 293 ms |
| Open 1,000 items | < 50 ms | 24 ms |
| Open 100,000 items, first ones / all | < 50 ms / < 800 ms | 13 ms / 735 ms |
| Scroll 100,000 items, slowest frame in 100, list / icons (120 Hz) | < 8.3 ms | 4.0 ms / 5.0 ms |
| Memory with 200 items / added by 100,000 | < 150 MB / < 120 MB | 108 MB / 61 MB |
| Idle, window showing | < 2 % of a core, < 130 wakeups/s | 0.9 %, 122/s |
| Idle, window hidden | < 0.3 % of a core, < 5 wakeups/s | 0.01 %, 1/s |

Benchmarks live in `xtask bench` (directory fixtures generated on tmpfs) and run on every PR;
regressions >10% fail CI.

### 8.2 Testing

- `xx-core`, `xx-vfs`, `xx-ops`, `xx-desktop`, `xx-thumb`: unit + integration tests against
  tempdirs; `proptest` for sort, selection and the ops planner; fault injection for ops (§6.5);
  `cargo fuzz` targets for `.desktop`, `.trashinfo`, `mimeapps.list`, `user-places.xbel`, service-menu
  parsers and archive listing.
- `xx-ui`: GPUI `test-support` tests for view state (navigation, selection, keyboard scripts,
  context-menu contents per selection), following `third_party/mkit/book/src/testing/`.
- End-to-end smoke: launch the binary in a headless KWin (`kwin_wayland --virtual`) session in CI,
  drive it via the single-instance D-Bus interface (open path, select, query state).
- Manual daily-driver checklist (`docs/dogfood.md`, created in M7) run before each release.

### 8.3 Robustness and security

- Never follow symlinks during recursive delete. Use `*at()` syscalls with dir fds (`openat2` with
  `RESOLVE_NO_SYMLINKS` where appropriate) to avoid TOCTOU in recursive operations.
- Filenames are bytes: support non-UTF-8 names end to end (`OsString`), display with replacement
  and allow rename/copy without loss.
- Untrusted content decoding out of process (§6.3); `.desktop` files from untrusted locations
  (Downloads, removable media, archives) are never executed without the "trusted"/executable check
  KDE uses.
- Panics are caught at the job boundary; a panic in a job marks the job failed and keeps the app up.
  Crash log with backtrace to `~/.local/state/xxplorer/logs/`. No telemetry.
- Logging: `tracing` with `RUST_LOG`-style filter, rotating file, `--verbose`.

### 8.4 Accessibility

Keyboard-complete operation is a v1 requirement. gpui-pre 0.3.5 has an AccessKit tree and mkit
components set roles/labels (found in M0); xx-ui's custom chrome must do the same, following
`third_party/mkit/registry/*/spec.md`. Verify the AT-SPI bridge with Orca/Accerciser in M2.

---

## 9. Milestones

Each milestone ends with a demo on the owner's machine and its exit criteria checked. Mark the
current one here: **current: M6** (M0–M3 and M5 done 2026-11-22; M4's USB hardware run remains
open; the mkit menu change awaits upstream review).

### M0 — Foundation and risk spikes (1–2 weeks)

- Workspace skeleton (§4.1), `rust-toolchain.toml`, exact pins (§2.1), CI (fmt, clippy `-D
  warnings`, test, `cargo deny`), `.gitignore` (`/target`, `/third_party/mkit`, `.cargo/config.toml`).
- Window with client-side decorations on KWin Wayland, header bar drag/maximize, window controls,
  mkit `SHADCN_DARK`, Geist fonts, fractional scaling check.
- **Spikes (each writes `spikes/<name>/RESULTS.md`):**
  1. Drag **out** of GPUI to Firefox/Kate/Dolphin on KWin (§6.6).
  2. Multi-MIME clipboard (copy files in xxplorer → paste in Dolphin and vice versa).
  3. External drop **in** from Dolphin/Firefox.
  4. `uniform_list` with 100k rows + live inserts at 120 fps; grid layout for icon view.
  5. xdg-activation token passing to launched apps.
  6. mkit consumer build on Linux: `sidebar`, `data-table`, `context-menu`, `segmented-control`,
     `breadcrumbs`, `search-field` render matching `design/Main.dc.html`.
- **Exit:** all six spikes have a verdict and, for any failure, a chosen workaround recorded in §10.

**M0 outcome (2026-11-22):** done. Workspace, CI, CSD shell (`docs/screens/m0-shell-list-shadcn-dark.png`).
Fractional scaling passes at 1.5× in a nested labwc (the owner's display was left at scale 1;
nested KWin ignores `--scale`) — `spikes/scale/RESULTS.md`, `docs/screens/m0-shell-fractional-1.5x.png`.

| Spike | Verdict | Results |
|---|---|---|
| 1 Drag out | Works on stock gpui-pre (`external_drag_payload`) | `spikes/dnd/RESULTS.md` |
| 2 Clipboard | GPUI can't; ext-data-control works both ways with Dolphin | `spikes/dnd/RESULTS.md` |
| 3 Drop in | Works on stock gpui-pre | `spikes/dnd/RESULTS.md` |
| 4 100k rows | 144 Hz, 0 drops (list and grid) once inserts are merged; listing 100k ≈ 145 ms → M1 must stream | `spikes/big-list/RESULTS.md` |
| 5 Activation | All paths focused at KWin's default level; use `open_url` + side-connection token | `spikes/activation/RESULTS.md` |
| 6 mkit components | Use search-field/dialogs/fields/menus; main-window chrome custom; DataTable not virtualized | `spikes/mkit-components/RESULTS.md` |

### M1 — Browse and open (2 weeks)

Local VFS, directory model + watching, list view only, sidebar Places/bookmarks
(`user-places.xbel`), breadcrumb + location bar, back/forward/up, hidden files, status bar (counts,
free space), MIME + Open / Open with / default app, launch in systemd scopes, Open in terminal,
CLI args + single instance, `org.freedesktop.FileManager1`, `.desktop` file.
**Exit:** `xdg-open ~/Downloads` and Firefox "Show in folder" open xxplorer at the right file.

**M1 outcome (2026-11-22):** done. Exit verified by `scripts/e2e/m1-xdg-open.sh` (a throwaway XDG
config where xxplorer is the `inode/directory` default, on a private bus with no activatable
services): `xdg-open <folder>` launches xxplorer there through KDE's real `kde-open`, a browser's
`FileManager1.ShowItems` opens the folder with the file selected, and a second `xdg-open` reuses
the instance. `scripts/e2e/m1-dbus-cli.sh` covers single instance (forward in ~3 ms), `--select`,
live watcher updates, `ShowFolders`, and leaving a deleted folder. Verified by hand with real input
(uinput): context menu (mouse + keyboard), Open with → KWrite in its own systemd scope, Shift+F4 →
Konsole in the folder, Ctrl+L location bar with Tab completion, Add/Remove Places (byte-exact
round trip on a copy of the owner's `user-places.xbel`).

Built: `xx-core::listing` (path-keyed selection, merges), streaming `list_dir_streaming` (256-entry
first batch), `xx-watch` (inotify, 50 ms coalescing, stat on the watcher thread), `xx-desktop`
(XDG dirs, places read/write, shared-mime-info globs/aliases/subclasses/comments, `.desktop` +
`mimeapps.list` cascade, Exec field codes, systemd-scope launching, terminal), `xx-sys` (D-Bus
single instance + `Locations` introspection, `FileManager1`, side-connection activation tokens),
`assets/*.desktop|*.service`, `scripts/install-local.sh` (`--default` makes it the system file
manager; not run on the owner's machine).

Not in M1 (moved): content sniffing (`magic`) → M2 (unknown files show an extension label);
"choose another app / set as default" dialog → M6 with Properties; drag folders into Places → M4
(with DnD; the context menu covers it now); xx-vfs crate split → M4 when trash becomes a backend.

Lessons: list-navigation keys must live in a focused `FileList` context, not the window (else
Backspace in a text field navigates back); mkit's `ContextMenu` neither occludes rows beneath it
nor has a usable focus handle before its first render (worked around: occluding backdrop, focus
two frames later; filed in R11).

### M2 — Views and selection (2 weeks)

Icon view and column view to the design, view switcher, per-folder view state, sorting, column
config, zoom, full selection model (rubber band, keyboard, type-ahead), filter-as-you-type, kind
icons (design style + system theme option).
**Exit:** all three artboards in `design/` are reproduced pixel-close at 1280×800 in both shadcn
themes (side-by-side screenshots in `docs/screens/`).

**2026-11-22 checkpoint.** List, icon, and column views are implemented. More options exposes
the view scope, sorting, zoom, and system icons. In Details, right-click the headers to choose
columns, drag a header to reorder it, or drag its right edge to resize it. Ctrl+1/2/3 switch
views, F10 opens More options, and Shift+F10 opens the item or background menu.

The KWin 1280×800 comparisons in `docs/screens/m2-*-vs-design.png` put the reference on the
left. The List, Icons, and Columns comparisons have 3.19–4.52% of pixels above the comparison
script's colour-difference threshold. Live sorting, volume space, and device rows account for
visible differences from the sample data. The Linux item-menu board has a separate comparison
in each theme.

**M2 done (2026-11-22).** mkit's ContextMenu gained separators, leading icons, destructive rows
and a minimum width (spec and tests in `third_party/mkit/registry/context-menu`; upstream change
pending review). The item menu now follows `design/ContextMenu.dc.html`: Open / Open with / Open
in terminal, then Cut / Copy / Copy path / Rename… / Duplicate here, then Move to Trash in the
danger colour, 260 px wide; Shift+F10 opens it at the selected item. Captured on a private
headless labwc at exactly 1280×800 (`scripts/design/shoot-headless.sh`, keyboard only) and
compared in `docs/screens/m2-context-menu-shadcn-*-vs-design.png` (4.1% light / 7.6% dark of
pixels above threshold; row geometry, icons, separators and colours match at full resolution).
Remaining, by design of the schedule: the Compress… / Add tag / Properties group arrives with
M6/M7, and mkit's KeyHint writes "Ctrl+Shift+C" where the board has "Shift+Ctrl+C". The macOS
artboard remains the M9 reference.

KWin input and private D-Bus `Locations` checks covered range selection, select all and invert,
type-ahead, live filtering, icon rubber band, column navigation, keyboard and Ctrl+wheel zoom,
Details resizing and reordering, folder layout restoration, and keyboard toggling of the global
view scope. Both M1 end-to-end scripts passed. The AT-SPI bridge exported the Details table on
KWin. Orca and Accerciser were unavailable on the test host (`spikes/m2-a11y/RESULTS.md`).

### M3 — Tabs, windows, split view (1 week)

Tabs with drag reorder, middle-click, session restore; multiple windows; split view with focus
handling.

Folders can open in a background tab by middle-click, or in a foreground tab with Ctrl+Enter.
`--new-tab` accepts folders and `--select` targets through single-instance D-Bus. A cold launch
without an explicit path restores windows, tab order, each window's selected tab, the active split
pane, and the divider ratio from the SQLite session. Window dimensions are recorded and placement
is managed by the compositor.

F5 copies the active selection into the other pane. F6 moves within a filesystem. Both refuse
existing destination names. Section 6.5's cross-filesystem move and recovery workflow is part of
the M4 job engine.

**Verified on KWin, 2026-11-22.** `scripts/e2e/m3-workspace.sh` passed with real input and a
private D-Bus session. It covered background tabs, drag reorder, keyboard cycling and closing,
both CLI open modes, pane focus, F5/F6, multiple windows, divider resizing, and cold restart.
Both M1 end-to-end regressions passed. The workspace demo is in
`docs/screens/m3-workspace-shadcn-dark.png`.

### M4 — File operations (3 weeks) — the critical milestone

`xx-ops` per §6.5 complete with journal, undo, conflict dialog, progress UI, trash (incl.
restore/empty), new folder/file/templates, rename/batch rename, symlinks, clipboard interop, DnD
internal + in + out (per M0 spike result).
**Exit:** fault-injection suite green; 50 GB mixed copy to a USB drive with a kill -9 midway
resumes cleanly; cut in xxplorer → paste in Dolphin works and vice versa.

**Status (2026-11-22): complete except the USB hardware run.** Split transfers, clipboard,
drag-and-drop, duplicate, links, rename and batch rename run as native journaled jobs; recovery
preserves completed items, including files checkpointed inside a partially staged directory.
Undo covers copies, moves, renames, new folders/files and Trash, and survives a restart. The
conflict dialog offers Skip / Keep both / Overwrite (files) / Merge (folders) with Apply to all;
a merge skips the folder itself and runs its contents as a child job into the existing folder,
so every merged item gets the same staging, conflict review and undo, and a merged move removes
the incoming folder only once it is empty. Repeated errors of one kind get "Skip all N like
this". Planning records allocated bytes and refuses before the first write when the remaining
copies can't fit (same-filesystem copies on btrfs/XFS reflink and are exempt). "Keep both"
keeps compound extensions together (`a (2).tar.gz`).

Verified: `cargo test -p xx-ops` (fault injection: ENOSPC, EIO, EACCES, torn journal, real
SIGKILL + resume, cross-device move recovery, merge, undo); `scripts/e2e/m4-ops.sh` (17 real-input
steps incl. Ctrl+Z after restart) and `scripts/e2e/m4-merge.sh` (folder merge and Skip all
through the UI); cut/paste with Dolphin both ways (`scripts/e2e/m4-clipboard.sh`). Details in
`spikes/m4-operations/RESULTS.md`.

Open: the **50 GB mixed copy to a USB drive with kill -9 midway** needs a USB drive attached to
the owner's machine (the same SIGKILL-resume path passes on tmpfs). Thumbnails in the conflict
dialog follow M5 (no thumbnail cache yet).

### M5 — Thumbnails and preview (2 weeks)

Thumbnail cache + generators + helper process, preview pane, Quick Look overlay, macOS-board-style
inspector content on Linux.

**M5 done (2026-11-22).** `xx-thumb` implements the freedesktop cache (URIs escaped as
GLib/KIO do; `Thumb::URI`/`MTime`/`Size` validation, accepting KIO's thumbnails, which omit the
mandatory `Thumb::URI`; larger flavors satisfy smaller requests; atomic 0600 writes in 0700
dirs; `fail/xxplorer-1/`). Decoding runs only in the `xxplorer-thumbnailer` helper (one process
per file: RLIMIT_DATA 512 MB, 20 s CPU, nice 10, no core dumps): raster images with EXIF
orientation and a 100 MB cap, SVG with local-file references refused, fonts ("Aa", or a
specimen at Quick Look sizes, rendered with only that font loaded), folder previews (2×2 of the
images inside, drawn in the folder glyph), and installed `.thumbnailer` programs (video, PDF,
office) under the same limits with a 15 s timeout. The helper records the original image size
(`Thumb::Image::Width/Height`). The UI asks for visible items first, newest first, then one
screen of lookahead; at most 4 helpers; queued requests are dropped on navigation; network
mounts are skipped. Decoded images are drawn through a byte-bounded LRU (256 MB).

The inspector (column view's last column; F11 in list and icon views) follows the macOS
board: a syntax-highlighted text excerpt (syntect, pure-Rust regex) or the thumbnail, name,
Kind · size, Created/Modified/Dimensions/Duration/Codecs/Audio/Title/Artist/Album (media via
`ffprobe`, a separate process with a 5 s limit)/Where/Permissions, and Open / Open in terminal /
Quick Look. Quick Look (Space) shows the item over the window: images up to a 4096 px render
from the helper (kept in `~/.cache/xxplorer/full`, not the shared cache) with zoom (wheel,
`=`/`-`/`0`, double-click) and drag-to-pan and a zoom readout; code highlighted in a virtualized
list (first 256 KB); Markdown rendered (pulldown-cmark: headings, emphasis, inline code, links,
nested lists, quotes, code blocks, rules); video, PDF and fonts as large thumbnails; folders with
their item count. Arrows move the selection, Esc or Space close.

Verified: `cargo test -p xx-thumb` (16: cache naming against the spec's example, KIO thumbnails
without a URI, invalidation, failures, EXIF rotation, SVG local-file refusal, fonts, folder
previews, full renders, thumbnailer registry and timeouts) and `xx-ui` tests for ffprobe
parsing, highlighting and Markdown; `scripts/e2e/m5-dolphin-thumbnails.sh` (a separate Dolphin
on a private headless labwc reuses thumbnails xxplorer wrote without regenerating them, and
xxplorer reuses Dolphin's); `scripts/e2e/m5-preview-tour.sh` (headless, keyboard-only captures
in `docs/screens/m5-*.png`: icon view with image, video, font and folder thumbnails; Quick Look
on code, Markdown and a zoomed image; the F11 inspector on a video); `scripts/e2e/m5-thumbnails.sh`
(KWin) from the first M5 pass.

Left for later (not blocking M5): archive entry lists arrive with M6 archives; image EXIF
summary beyond dimensions; the Markdown renderer skips tables and images.

### M6 — Devices, network, archives, properties, service menus (3 weeks)

udisks2 devices (mount/unmount/eject/LUKS), FUSE/gvfs mount discovery, SFTP backend, SMB (spike →
implement), Connect to server, archive browse/extract/compress, Properties dialog (permissions,
owner, checksums, folder size), service menus.

**In progress (2026-11-22).** Devices and Network show mount-table and udisks2 volumes.
Properties is available from Alt+Enter, the item context menu, and FileManager1. It shows
live folder sizes, permissions and ownership, MIME defaults, and on-demand checksums.
Matching KDE service actions appear in the item context menu. Verification is recorded
in `spikes/m6-properties/RESULTS.md`.

Connect to Server accepts SMB and SFTP addresses and can save them in the shared KDE Places file.
SMB uses GIO with GVfs. Native SFTP mounts through FUSE with SSH agent authentication,
OpenSSH config aliases, and explicit confirmation of unfamiliar SSH host keys. The mount is
writable in the shape the job engine needs: inode numbers last the session and follow
renames, `RENAME_NOREPLACE` uses SFTP rename (which never overwrites), plain rename uses
`posix-rename@openssh.com`, exchange is refused, `fsync` maps to `fsync@openssh.com`, and
attribute changes never pass through a remote symlink. Symlinks are created only on
OpenSSH-family servers, whose argument order is known. The loopback tests, including a
staged job copy onto the mount, are recorded in [the network spike](spikes/m6-network/RESULTS.md).

Archive browsing and extraction support ZIP, TAR, TAR.GZ, TAR.BZ2, TAR.XZ, TAR.ZST, and 7z.
Compression writes the same formats except 7z. Archive jobs use private staging, commit
without replacing a destination, and support pause, cancel, restart recovery, and Undo for
unchanged outputs. Properties can apply permission and ownership edits to folder contents.
See [the archive spike](spikes/m6-archives/RESULTS.md).

Recursive permission and ownership changes are journaled jobs (`xx_ops::AttributeJob`,
`attr-*.jsonl`): the plan with every entry's starting attributes is durable before the first
change; only the edited permission bits change on each entry; after a crash an entry already
showing the target attributes on the same inode counts as done, any other change fails that
entry, which the job card can Retry (re-reading its current state) or Skip; unfinished jobs
come back after a restart. Tests: `crates/xx-ops/tests/attributes.rs`.

Open: SMB validation on `mars`, and manual verification of removable and LUKS devices.

### M7 — Search, tags, recents, settings; switch the default (2 weeks)

Recursive/content search, saved searches, tags (xattr) + tag sidebar, Recent, settings UI, keymap
presets + shortcut editor, command palette, `docs/dogfood.md`.

**In progress (2026-12-02).**
- **Search is done.** `crates/xx-search` (headless) holds a query language and a parallel
  walker:
  - words and globs on names; `ext:`, `kind:`, `size:`, `modified:`, `path:`, `tag:`,
    `content:` and `hidden:`, with `-` negating;
  - built on `ignore` and ripgrep's searcher, skipping network and FUSE mounts below the root.

  Typing in the header field still filters. Enter or Ctrl+Shift+F searches below the folder,
  and results stream into a list with a Path column relative to the search folder. Escape
  returns to the folder's own view. Saved searches live in
  `$XDG_DATA_HOME/xxplorer/searches.toml`, appear under Searches below Places, and are saved
  from the ⋯ menu.

  Checks: unit tests of the grammar, engine tests on a real tree, and
  `scripts/e2e/m7-search.sh`. A whole-home search (14.3 M entries) takes about 55 s, with the
  first results after 0.16 s.
- **Tags are done.** `xx_core::tags` reads and writes `user.xdg.tags`, as Dolphin and Baloo do,
  and keeps a store (`$XDG_DATA_HOME/xxplorer/tags.toml`) with each tag's colour and its known
  files. In the UI:
  - the item menu's Tags ▸ ticks tags on and off and offers New tag…;
  - the sidebar's Tags section shows a coloured dot per tag;
  - clicking a tag shows its known files at once, then searches home for files tagged
    elsewhere and remembers them.

  Check: `scripts/e2e/m7-tags.sh` (a file tagged with `setfattr` is found too).
- **Recent is done.** `xx_desktop::recent` reads `recently-used.xbel` and KDE's activity
  database (read-only), merged by path, newest use first. The sidebar's Recent group has Recent
  Files and Recent Locations: the files' folders plus folders KDE recorded, home left out. Each
  is a list sorted by last use, which shows in the Accessed column, with paths relative to home.
  Check: `scripts/e2e/m7-recent.sh`.
- **Command palette is done.** Ctrl+K (or Ctrl+Shift+P) opens a fuzzy list of every labelled
  action with its shortcut, then Places, frecent folders and recent locations. Enter runs the
  action in the focused pane or opens the folder. Frecency (`xx_core::frecency`, zoxide-style
  ranks with ageing) counts every folder opened, in `$XDG_STATE_HOME/xxplorer/frecency`.
  Check: `scripts/e2e/m7-palette.sh`.
- **Keymaps are done (S37).** `~/.config/xxplorer/keymap.toml` holds a preset and per-action
  keys (`xx_core::keymap`). The presets:
  - Dolphin: the built-in keys;
  - Finder: Cmd as Ctrl; Enter renames, Ctrl+Down opens, Ctrl+I is Properties, Ctrl+1/2/3
    switch views;
  - Windows Explorer: Alt+P or Alt+Shift+P the inspector, Ctrl+E or F3 search, Alt+D or F4
    the location bar, Ctrl+D to Trash, Ctrl+Shift+1–4 icons and 5–6 list; split view has no
    key. Ctrl+Shift+N and Ctrl+Shift+C are already the built-in keys.

  `xx_ui::keymap::apply` rebuilds GPUI's keymap: a changed action keeps the contexts of its
  built-in keys. Settings ▸ Keyboard picks the preset and changes any action's keys (press the
  new shortcut; Backspace clears) or resets them, and the change applies at once. Checks: GPUI
  tests (every preset applies cleanly; Finder moves Enter from Open to Rename) and
  `scripts/e2e/m7-keymap.sh`.
- **The first-week settings are done** (settings backlog P1: S2, S3, S8, S10, S12, S20, S24,
  S26). They are kept in `GeneralPrefs` and `PreviewPrefs` (`xx_core::config`). The pane gained
  three sections: General (startup, other apps, tab bar, middle click, split view),
  Confirmations, and Previews. The other settings went into existing sections: sorting rules
  and extensions under View, typing and programs under Behaviour. Each applies live, from the
  pane or a hand edit.
  - Confirmations: Delete can ask, and Shift+Delete, Empty Trash and closing a window with tabs
    can stop asking. Each dialog has "Don't ask again".
  - Programs: `xx_desktop::executables` decides whether a file runs, opens or asks, and runs it
    alone or in the terminal.
  - Previews: the size limits, network shares, folder previews and eight kinds of file reach
    the thumbnail queue and the helper.

  Checks: `scripts/e2e/m7-settings.sh` (startup, split, sorting, typing, a missing startup
  folder) and `scripts/e2e/m7-settings-p1.sh` (extensions, programs, confirmations, other apps,
  split view), plus config and pane tests.
- **`docs/dogfood.md` is written:** the manual daily-driver checklist by §5 area, the §8.1
  budgets, and the owner-only steps to switch the default (`scripts/install-local.sh
  --default`) and back.
- **Left in M7:** running the dogfood checklist and switching the default on the owner's machine
  (owner only).
**Exit — daily-driver gate:** every **v1** row in §5 passes the dogfood checklist; budgets in §8.1
met; xxplorer set as the default file manager on the owner's machine; Dolphin uninstalled-able
without loss (trash, places, tags, thumbnails all carried over).

### M8 — 1.0 polish and "later" items

The open stories are in [`backlog.md`](backlog.md): polish (B1–B27), what Explorer, Finder and
Dolphin still do better (V1–V23), settings (S1–S46), NFS and SMB shares (N0–N19), phones
(PH0–PH16), Convert (CV-001…), macOS (MAC-…) and Windows (WIN-…). The eight files they came from,
with the full reasoning and completion logs, are in
[`docs/legacy/xxplorer/`](../docs/legacy/xxplorer/).
Disk Usage, a treemap view in xxplorer plus a standalone `xxdu` app (ncdu/WinDirStat style), has
its own plan and milestones D0–D5 in [`plan-ncdu.md`](plan-ncdu.md). It lives in its own crate
(`xx-du`, headless) and UI module (`xx-ui/src/diskusage/`).
Extract (a context-menu Extract Here / Extract to / Extract To… / Test Archive set for 7z, RAR,
zip, tar.zst, tar.gz and other common formats, with a modal progress dialog and a verbose black
console) has its plan and milestones E0–E5 in [`plan-extract.md`](plan-extract.md).
Disk Imager (writing Linux ISOs and disk images to USB drives: "Flash to ▸" on image files, a
Flash view reached from My Computer's USB drives, and a standalone `xximg` app) has its plan and
milestones I0–I5 in [`plan-imager.md`](plan-imager.md). It lives in its own crate (`xx-image`,
headless) and UI module (`xx-ui/src/imager/`); nothing is built yet.

Folders tree panel, expandable rows, group-by, embedded terminal (F4), polkit admin mode, Baloo
and plocate search backends, comments/ratings, select-by-pattern, light/high-contrast audit, Arch
package + AUR (`xxplorer-git` and a release `xxplorer`), AppStream metainfo, man page, release
process.

### M9 — macOS

The native app builds and runs on Apple silicon. It uses native window controls and menus,
Finder-style shortcuts and the shared GPUI views. See [the macOS port notes](docs/port-macos.md)
for build instructions, hardware verification, and the porting checklist. The remaining work, with
priorities and order, is in [`backlog.md`](backlog.md) (MAC-…; its decisions are MAC-DEC1 to
MAC-DEC11 there).

---

## 10. Risks and open questions

| # | Risk / question | Plan |
|---|---|---|
| R1 | ~~Drag-out from GPUI on Wayland~~ | **Closed (M0):** supported by gpui-pre 0.3.5, verified into Dolphin. Residual: no move/copy feedback to the source. |
| R2 | GPUI clipboard is text/image only | **Resolved (M0):** ext-data-control via `wl-clipboard-rs`, verified with Dolphin. Residual: compositors without data-control need a gpui-pre patch. |
| R3 | mkit components are all `implementation_in_progress` | Fix upstream in mkit (PRs against `s4njee/mkit`), bump the pin deliberately; keep local `[patch]` only while a PR is open |
| R4 | gpui-pre 0.3.5 is a Zed snapshot; upgrades break things | Exact pins; bump only together with mkit; one bump per PR with spike re-runs |
| R5 | AT-SPI accessibility on Linux depends on GPUI | M2: AT-SPI exported the Details tree on KWin; Orca and Accerciser interaction remains to be checked |
| R9 | ~~Fractional scaling unverified~~ | **Closed (M0):** native 1.5× in nested labwc via `wp_fractional_scale_v1`. Residual: 1.25× and KWin's own path untested |
| R10 | Activation via side-connection token may be rejected at stricter focus-stealing levels | Re-test at Medium/High in a throwaway session; fallback: gpui-pre `request_activation_token` patch |
| R11 | mkit main-window components lack icon slots/sections/separators; DataTable not virtualized; ContextMenu lacks the item's design width and leading icon API, doesn't occlude, and its `focus_handle()` is detached before first render | Custom chrome in xx-ui on mkit tokens; menu workarounds in `crates/xx-ui/src/shell/mod.rs`; upstream asks listed in `spikes/mkit-components/RESULTS.md` |
| R6 | SMB compatibility on `mars` | Loopback Samba passed with GIO/GVfs. Confirm on the owner's NAS when reachable. Share backlog N0 measures both protocols on `mars`. |
| R7 | `org.freedesktop.FileManager1` name contention with Dolphin | `ReplaceExisting` + docs; test with Dolphin installed |
| R8 | Thumbnailer security | Helper process + rlimits + timeouts; seccomp later |
| Q1 | Second item in the context menu's "Compress…" group is icon-only in the mock — Extract, Add tag, or Share? | Ask the owner; default to **Add tag ▸** (tags are in the design's sidebar) |
| Q2 | Default Enter behaviour (open vs rename) | Dolphin preset: open. Confirm with the owner |
| Q3 | Icon style default: design's monochrome vs Breeze | Design style default; confirm in M2 review |

---

## 11. Decision log

The standalone xview handoff uses the registered desktop entry and preserves the
user's file associations. Its implementation and verification are tracked under
[M2 in the xview plan](../apps/xview/plan.md#m2-verification).


| Date | Decision |
|---|---|
| 2026-12-17 | "When Plugged In" (MAC-E8, V23) remembers devices by their filesystem's UUID (Disk Arbitration on the Mac, udisks2's `IdUUID` on Linux, now `Volume::uuid`), not by name or disk id: names repeat and `disk4s1` is reused by the next drive. Choices live in `$XDG_CONFIG_HOME/xxplorer/devices.toml`, not config.toml, because they are a list of devices rather than settings; Settings ▸ Behaviour lists them. Nothing happens by default, and nothing is asked when a device arrives: the choice is made in the drive's sidebar menu. A device counts as plugged in only if it appears while xxplorer runs and is mounted within 30 s; disk images (opened as they attach), internal disks and locked drives never count. An encrypted drive is chosen for once unlocked, by its volume's UUID, which is what arrives. |
| 2026-12-16 | Git badges (polish backlog B24) ask the `git` command, not a library: `git status --porcelain=v1 -z --no-renames -- .` in the folder shown, with `--no-optional-locks` so a `git commit` in a terminal never meets our index lock. It adds no dependency and reads every repository Git itself can (worktrees, submodules, sparse checkouts). It runs only in folders below a `.git` and off the UI thread, never on network mounts, in Trash or in search results, and again when the folder's watcher sees a change, when the index or HEAD changes, or every 10 s for changes further down (17 ms for this whole repository). Unchanged and ignored items get no badge, unlike Dolphin's green tick, so a clean tree looks clean. On a Mac only a real `git` counts (Homebrew's, or the developer tools' found with `xcode-select -p`): `/usr/bin/git` alone offers to install the tools. `[files] git_status` turns it off. |
| 2026-12-16 | A host typed alone in Connect to Server (`mbp.local`, `nas`, `alice@mbp`: no scheme, port, share or path; `xx_sys::network::host_only`) is no longer taken as SMB straight away, as Finder does. If its SSH port answers within 2 s (`sftp::answers`, after the user's SSH config, so aliases work; a ProxyJump or ProxyCommand host counts as answering), xs is tried, then SFTP; otherwise SMB, as before, so a NAS with only SMB still lists its shares. xs signs in through `ssh` without asking, so any failure there (no xs on the host, a password, an unknown key) falls to SFTP, which asks. The Connect via SFTP dialogs (right pane, Paste from Another Computer) try xs, then SFTP. The task answers which address it used, so Recent and the sign-in sheets name the one that worked. mDNS names already resolved through systemd-resolved; the reported trouble was the bare name going to SMB. |
| 2026-12-15 | Panes in step (backlog-ui.md UI-16) follow moves, not names: going up two levels and into `c` in one pane does the same in the other, from where each was when they last matched. A folder the other side lacks leaves it where it is, with a notice, rather than turning the mode off; the next move that matches catches up. It is a state of the tab for this run only, not kept with the session, so a restored window never moves a pane by surprise. |
| 2026-12-15 | The first-run card (backlog-ui.md UI-40) shows only on a plain launch: no folder, address or `--service`, no session database yet (`state.sqlite`) and no `$XDG_STATE_HOME/xxplorer/welcomed`. An app that opens xxplorer on a folder (a download's "Show in folder") gets the folder, not a greeting; the card waits for the next plain launch. It also keeps the e2e scripts, which start on a folder with fresh state, free of it. The check runs before `xx_ui::init`, because the conversion queue opens the session database from there. |
| 2026-12-14 | Gallery view (Ctrl+4) is restored from the old repository's `codex/windows-port` branch (commit `dc87324`, 2026-12-05). That branch was never merged, so the import of 2026-12-09 left it out. It is a view of a folder, separate from the Gallery page: the selected file fitted in the main area and a thumbnail strip down the right side (the owner's layout, not Finder's). A click in the strip only selects, even with single-click opening. The strip is compact (owner request): 48 px thumbnails with only a name, and a zoom of its own from 32 px up, where it used to share Icon view's. Both the mode and that zoom are kept per folder. Check: `scripts/e2e/folder-gallery-view.sh`. |
| 2026-12-14 | Cloud items (MAC-C3 to C6). A job that reads online-only files downloads them in a phase of its own before it writes anything (`operations/cloud_fetch.rs`), so a cancelled download leaves nothing at the destination. Keep Downloaded uses Finder's undocumented mark. Trashing cloud items asks by default (`[confirm] cloud_trash`), because it removes them from other devices. Apps' iCloud folders are listed only after the user opens them in the sidebar (`[sidebar] cloud_apps`), because macOS asks for permission. `[sidebar] cloud = false` hides the section. Sharing goes through the system's share sheet only: the public call for a link would publish the file to anyone. `xx-sys` now uses AppKit for the sheet and providers' icons. |
| 2026-12-13 | iCloud Drive and other providers' folders have a Cloud section in the sidebar (MAC-C4, the owner's request). It isn't kept in `user-places.xbel`: the folders come and go with the accounts, and the file is Dolphin's. Paths inside one start at its name, as for shares. |
| 2026-12-13 | Cloud status on the Mac (MAC-C2): asked for item by item through `NSURL` and asked again while shown, because macOS announces no uploads. A file presenter would be told, but it makes other programs wait for us. The design has no cloud badges: they have a narrow column beside the names as in Finder (the owner's request), shown only in cloud folders, and an item that is simply here has none. The owner supplied the icons, which keep their own colours in every theme: blue by default, or metal outlines (`[appearance] badges`). |
| 2026-12-13 | Online-only files on the Mac (MAC-C1): whatever xxplorer reads by itself holds `xx_core::cloud::no_downloads()`, at the lowest function that opens the file, so every caller is covered. The app as a whole may download, because a copy that failed on cloud files would be worse. New background readers and helper programs must use the guard and `pass_on`. |
| 2026-12-13 | The Mac's Trash is the system's (MAC-F3), through `NSFileManager.trashItem`, which also writes the notes Finder's Put Back reads. We read them too, from `.DS_Store`, and never write that file. The system picks the stored name, so an interrupted move is found by inode instead of by name. The freedesktop Trash stays in the code for Linux, for tests, and to empty the Mac app's old one. |
| 2026-12-13 | Trashing and Undo must work without Full Disk Access, so the engine opens the Trash folder for search only. Only the Trash view needs the permission, and it says so instead of showing an empty list. |
| 2026-12-13 | Locked files on the Mac (MAC-F4): the engine refuses with a typed error before changing anything, and the interface asks. The answer is journaled before the item is unlocked, so a resumed or discarded job always locks it again. Only the Locked and append-only flags are lifted, never an access rule, an administrator's lock or a system protection. A locked item makes Trash and Delete ask even when confirmations are off. |
| 2026-12-13 | Giving up an interrupted overwrite (Discard, Skip or Keep both) returns the old item to its name. On shares without an atomic exchange it had been moved aside first, and was deleted with the job's stage. If something else has the name by then, the old item is kept and the error says where. |
| 2026-12-13 | Mac copies within an APFS volume are clones (MAC-F2), made file by file inside the job's stage so that the journal, resume and Undo don't change. The free-space check leaves them out, item by item, on Linux too. |
| 2026-12-13 | On macOS, `SEEK_DATA` is trusted only for uncompressed, downloaded files on APFS. A compressed file reports one big hole, so until now it was copied as zeros with no error. |
| 2026-12-13 | Mac copies keep the creation date, ACL and flags (MAC-F1). Children get them in the stage. The top item's lock and "deny delete" rules wait until after the publishing rename, which they would block. They are journaled with the item's checkpoint, so a resumed job finishes them even if the source is gone. ACLs follow `cp -p`: the item's own rules, plus what the new folder hands down. What a destination can't store is journaled too and shown in the job's result. |
| 2026-12-13 | macOS has two "not supported" codes (45 and 102). `tree::unsupported` accepts both, so the share fallbacks now run there. Without it, every copy to exFAT failed. On both platforms, extended attributes are now written before the mode, because a read-only file refuses them. |
| 2026-12-13 | Mac backlog (owner request): `backlog-mac.md` plans a first-class macOS file browser, in three stages. Data safety comes first. On the owner's Mac, a copy dropped the creation date, ACL and file flags without reporting it, and used full disk space where an APFS clone uses none. Its decisions D1–D11 are recommendations until the owner confirms them. |
| 2026-12-13 | A system without a shared-mime-info database (macOS) uses xxplorer's own table of common types, `xx-desktop/src/mime_builtin.txt`, with shared-mime-info's type names, so type icons, kind names, thumbnails and previews work as on Linux. Any database with types replaces the whole table. `UTType` can extend it later for types registered by Mac apps. |
| 2026-12-13 | External drives on the Mac (MAC-E1, owner request). `xx_sys::drives` is now the one way the UI changes a drive: udisks2 on Linux, `diskutil` on the Mac, with Disk Arbitration for the list and live changes. `diskutil` was chosen for actions because it names the program that keeps a disk busy and needs no administrator. `Volume::drive` groups the volumes on one piece of hardware, on both systems, so Eject moves tabs out of all of them and asks about jobs on any. New dependency: `objc2-disk-arbitration` (macOS only). Epic E in `backlog-mac.md` plans cameras, phones and other devices. |
| 2026-12-14 | App icon: the owner's blue folder replaces the Graphite artwork (2026-12-04). The source is `assets/icons/folder-source.png`, and `scripts/make-icons.py` builds the nine hicolor sizes and the Mac's from it. macOS 26 puts a grey tile behind any icon that isn't its rounded square (**measured**), so the Mac version has a white tile. The old SVG stays in `assets/icons/` but nothing uses it, and xxdu keeps its own icon. |
| 2026-12-14 | Owner requests. (1) A new installation starts in Blackbird with a red accent, `#e5484d` (the pane's Red swatch), instead of following the desktop. It is only the default: saved choices are kept, and System, Plasma's accent and the theme's own amber can still be picked. An installation that saved a theme but no accent turns red too. (2) Selected rows are square in every theme, so the accent bar is straight and doesn't bend round the corners: sidebar, drives, folder tree, saved servers, and the list and column views. |
| 2026-12-14 | Dark is OpenCode's desktop look (owner request): its greys, blue accent, Inter and OpenMono, 13 px text, and corners of 10 px on panels and 6 px on rows. The numbers come from OpenCode's own theme files (MIT, commit f938afa). It replaces the mkit-dark values in `design/mkit-tokens.json`. It lives in the shared kit (`crates/gui/blackbird`), so xxtract's Dark changes too. The content is an inset panel on a darker window, and a selection is a grey fill with no accent bar. Dark's automatic size is 100 %, because the 13 px is already the size asked for (90 % in the other themes). The default red accent doesn't apply to Dark until a colour is picked. The fonts are cut down by `crates/gui/blackbird/assets/make-opencode-fonts.py`, with their licences beside them. |
| 2026-12-14 | Settings has a full-height sidebar with an icon per section, like the main window's, in place of mkit's `Tabs` (owner request). The dialog is 840 × 640 and shrinks with the window. The pane covers the dialog's own padding and title, so mkit isn't forked. |
| 2026-12-14 | The sidebar and My Computer list a ZFS pool without the datasets inside it (owner request). Settings → View → Sidebar, or `[sidebar] zfs_datasets = true`, lists them too. A dataset is left out only when its parent dataset is listed and its mount point is inside the parent's, so one mounted elsewhere stays reachable. `volumes::list` still has every volume, for free space and trust checks. |
| 2026-12-14 | End-to-end scripts use Dark only when they test it. Dark's rows and sidebar differ from the other themes', and most click positions were measured with the sizes Light and High contrast share. Scripts that read text run in Light; the ones that measure brightness run in High contrast. |
| 2026-12-14 | The default scale is 85 % in every theme, at Plasma's default 10 pt and in proportion from there (owner request). It replaces 90 %, and Dark's own 100 %, so Dark shows OpenCode's sizes exactly only with the Scale slider at 100 %. A saved scale is kept. |
| 2026-12-14 | Devices and Network rows in the sidebar ("Locations" on the Mac) are two lines, the name and the usage bar (owner request). The "free of" caption is gone there; My Computer and the status bar still give the numbers, and a screen reader hears them with the row. |
| 2026-12-14 | Context menus open a submenu when the pointer rests on its row for 100 ms (owner request); before, only a click or Right did. mkit's `ContextMenu` does it, with three things hovering needs: a diagonal move to the submenu doesn't close it (a sibling row takes over after 300 ms at rest), the submenu opens level with its row and on whichever side has room, and the panes already open never move. It is a local change to `third_party/mkit`, not yet upstream, and needs an `MKIT_REV` bump once it is. |
| 2026-12-14 | macOS's own files (`._*`, `.DS_Store` and others, `hidden::system_file`) stay out of sight on the Mac even with Ctrl+H, unless `files.system_files` is on. `files.companion_files = false` keeps copies to exFAT, FAT and some shares free of `._` files, at the cost of tags, comments and quarantine (MAC-F6). Linux shows and copies these files as before. |
| 2026-12-14 | On the Mac, `xx-ops` asks other apps to make way (`NSFileCoordinator`) before it moves, replaces, trashes or deletes an item in a cloud folder, and nowhere else (MAC-F7). The claim lives on a thread of its own, so a job waiting for an app can be cancelled. |
| 2026-12-14 | Free space has one source, `xx_core::fs::free_space`. On a Mac it includes purgeable space, as Finder's figure does (MAC-F8). `xx-core` gains `objc2-foundation` on macOS, for that only. |
| 2026-12-14 | The zoom slider goes further (the owner's request): icons up to 512 px (was 256), and three more row sizes with icons of 48, 64 and 96 px (was 32). Rows show a file's thumbnail from 48 px. Saved zoom levels keep their meaning. |
| 2026-12-14 | Finder aliases (MAC-F10), translated folder names (MAC-F11) and file versions (MAC-F12) are read in `xx-core` (`alias`, `localized`, `versions`) and written through `xx-ops`. All three do nothing on Linux. Folder names are translated from the system's own tables, so that the rest of the app and its dialogs stay in English. |
| 2026-12-14 | On the Mac, a copy hands its files to the disk and settles them together, and the journal lists them only after that (MAC-F13). On one APFS volume, barriers keep the order in between. Linux still syncs each file. |
| 2026-12-14 | A conversion may claim its name with an empty file where no rename refuses to replace (exFAT, FAT, some shares). This reverses the rule against it in `publish.rs`: a note in the stage now lets the next conversion or Undo finish an interrupted one (MAC-F14). |
| 2026-12-14 | The permissions doctor knows System Integrity Protection and the sealed system volume, and menus grey out what they forbid (MAC-F9, `access::refused_by_system`; always `None` on Linux). |
| 2026-12-14 | File names are compared by the rules of the disk they are on (MAC-F5; `xx_core::names`). A copy whose names don't all fit at the destination (`Foo` and `foo` onto FAT, or most Mac disks) is refused before it starts; before this, one of the two was silently lost. Filter, type-ahead and search treat composed and decomposed accents as equal on both platforms. Adds `unicode-normalization`, already in the lockfile. |
| 2026-12-14 | Six changes of 2026-12-05 are back (owner request). They were only on the `codex/windows-port` branch (`dc87324`), which was never merged: the Up and Split toolbar buttons, Connect via SFTP into the right pane, unpinned folders in Size and Kind sorting, scrollbars in the file views, picture thumbnails in List and Column view, and the terminal choice. The rows below keep that branch's decisions. Its Disk Usage changes were compared too: all of them belong to the Windows port, and stay there. Its separate sidebar accent bar is not restored, because the owner has since asked for flat highlights. |
| 2026-12-14 | Up one folder sits to the left of Back and Forward, shares the Alt+Up action and is disabled where there is no parent. One Split button per tab opens the two-pane view and becomes Close while split, with F3's action and preference; it keeps its place and loses its label when space is tight. |
| 2026-12-14 | Connect via SFTP uses the existing connection, sign-in and host-key flow. Only a successful connection replaces the originating tab's right pane, or makes one; the left pane and the divider stay, and a connection that finishes in another tab doesn't switch tabs. Connect to Server still opens in the current pane. The Mac doesn't show the command until it can mount SFTP (MAC-N5). |
| 2026-12-14 | Size and Kind sorting do not pin folders. Size puts folders, which show no size, after the files in either direction. Kind treats folders as one group and reverses with the sort direction. Other sort keys keep the Folders first preference. |
| 2026-12-14 | File views, including Gallery's strip, have a slim scrollbar when the files overflow. The thumb drags, and a click on the track jumps without selecting. In List view it stays at the visible edge when the columns scroll sideways. |
| 2026-12-14 | Pictures show their thumbnail as the icon in List and Column view at every size, fitted inside a square box so a tall one can't reach the next row. The thumbnail helper takes its arguments as bytes, so a picture whose name isn't valid UTF-8 gets one too. |
| 2026-12-14 | Open Terminal Here uses `[general] terminal_app`, "Terminal application" in Settings, General. A folder item opens that folder; a file or the background opens the current one. Automatic finds a terminal on Linux and means Terminal on the Mac. Paths are passed as bytes, never through a shell, and a terminal that isn't installed is named in the status bar. |
| 2026-12-14 | On the Mac the header is the toolbar and the window buttons sit over the sidebar (MAC-A2). The boards are captures of the app in that layout ([design/MacViews.html](design/MacViews.html), MAC-A1), since it was settled in the app and not on paper. |
| 2026-12-14 | The Mac's menus are built from the front window's state, and no item has a key without a modifier, whatever key map is chosen (MAC-A3). Finder's keys win over ours: the palette is ⇧⌘K, the inspector ⇧⌘P, disk usage ⌥⌘U, Search Below ⌥⌘F (MAC-A4). |
| 2026-12-14 | Text fields on the Mac get their editing keys from `xx-ui/src/text_keys.rs`, before any shortcut (MAC-A11): mkit's field has only the basic ones. It should move to mkit, after which the module goes. |
| 2026-12-14 | Grouping is part of the listing on every platform (MAC-A14): groups have a fixed order and come before the sort. The lines of a grouped view are equally high, a row of tiles taking several, so the lists stay virtual. Off unless chosen. |
| 2026-12-14 | Sizes and dates on the Mac follow Finder and Language & Region (MAC-A17). Linux keeps the design's one decimal and the `LC_TIME` formats. |
| 2026-12-14 | A saved window names its display, and on macOS carries the system's own state for its Space (MAC-A12). Both are in a table of their own, so an older build still reads the session. |
| 2026-12-14 | No see-through sidebar or Liquid Glass for now ([RESULTS](spikes/mac-materials/RESULTS.md), MAC-A13): GPUI only blurs behind the whole window. |
| 2026-12-14 | On the Mac, tags are Finder's (MAC-S1): the attribute and the old label colour are written directly, not through `NSURL`. macOS has no public list of tags, so the list is Finder's favourites and what Spotlight knows. Open With uses Launch Services (MAC-S2, `xx_sys::openers`) instead of `.desktop` files. |
| 2026-12-14 | Get Info on the Mac (MAC-S3, S4): comments are handed to Finder by Apple event, because it keeps them in its own database. Access levels use Finder's words but never take the execute bit from programs or folders. Access rules are edited in `xx-ops` (`native/rules.rs`). |
| 2026-12-14 | A Mac without a places file starts with Finder's own sidebar favourites (MAC-S5), read once through the deprecated `LSSharedFileList`, as nothing replaced it. |
| 2026-12-14 | Services (MAC-S7) come from the system's `pbs` list and run by name. Two methods added to GPUI's app delegate offer the selection to the menu bar's Services menu. Scripts use a small dictionary (MAC-S10, `assets/macos/xxplorer.sdef`); actions in the Shortcuts app itself need Swift and are left out. |
| 2026-12-14 | Apps and other packages are never merged on the Mac (MAC-S8). Replace moves the old one to the Trash and copies the new one, which keeps the signature valid. |
| 2026-12-14 | Undo of New Folder with Selection is one step and also removes the folder, if it is empty (MAC-S13). On Linux too. |
| 2026-12-14 | Rotating a picture on the Mac changes only its orientation mark (MAC-S11), so it loses no quality. Programs that ignore the mark show it unturned. |
| 2026-12-14 | Uninstall (MAC-S15) lists only items in the user's Library named exactly after the app or its identifier. It would rather leave something behind than offer another app's files. All of it goes to the Trash in one Undo step. |
| 2026-12-14 | Import from iPhone (MAC-S16) isn't built: AppKit fills its menu only when really opened ([RESULTS](spikes/mac-import/RESULTS.md)). |
| 2026-12-14 | Thumbnails on the Mac come from Quick Look first, then our helper (MAC-Q1). Its cache is xxplorer's own folder, not the freedesktop one, so it can be pruned: at 1 GB, to 750 MB. Text files keep their icons. |
| 2026-12-14 | Kinds on the Mac use Finder's names, except where Finder only says "Document" (MAC-Q3). Media details come from AVFoundation, ImageIO, PDFKit and Spotlight (MAC-Q4). |
| 2026-12-14 | Quick Look stays ours on the Mac and shows the system's `QLPreviewView` for what we can't draw (MAC-Q2, [RESULTS](spikes/mac-quick-look/RESULTS.md)). Apple's panel is a setting, off by default. |
| 2026-12-14 | Photo pairs (MAC-Q6) are a question when one half is moved or trashed, not one item in the list. Off by default. The key `[files] keep_pairs` works on Linux too, but only the Mac's settings show it. |
| 2026-12-14 | Text in pictures (MAC-Q7) is read on the Mac itself by Vision, only for a picture that stays in Quick Look. Selection goes by word. |
| 2026-12-14 | Corners are a setting, Rounded or Sharp (`[appearance] corners`), in every theme. Sharp squares the kit's and mkit's radii, our rows, panels, fields, bars and scrollbars, and on Linux the window's own corners. Dots, switch knobs, window buttons and file icons stay as drawn. The Mac's window corners are the system's. |
| 2026-12-14 | On a Mac, searches use Spotlight (MAC-X1) through the MDQuery API, which streams results; `mdfind` prints nothing until it finishes. Spotlight answers only where it indexes the folder and when hidden files are hidden. Otherwise the search walks the disk, and the status bar says why. Results are checked against the query, except content and metadata, where the index is trusted. |
| 2026-12-14 | Mac search has a scope, This Mac or the folder, and Kind, Tag and Date menus that write ordinary query terms (MAC-X2). One query language, so the menus can't disagree with typing. This Mac is Spotlight only: it never walks the whole disk. |
| 2026-12-14 | Smart Folders (MAC-X3): Finder's run their own Spotlight query, untranslated, so the results are Finder's; the terms we can't say are named. Ours are also written as `.savedSearch` when every term has a Spotlight equivalent, with our text kept beside Finder's raw query. Finder's structured criteria rows aren't written: the raw query is what Finder itself runs. |
| 2026-12-15 | Mac disks (MAC-D5, D6): Format and the Disk Imager read the Mac's disks from `diskutil` plists into the same snapshots as udisks2 on Linux and keep the same rules, plus two of the Mac's own: never a disk with a volume under `/System/Volumes` (the startup disk), never a Time Machine disk. An APFS volume is treated like a LUKS cleartext device on its partition, so formatting it takes the whole container (through `diskutil apfs deleteContainer`, which `eraseVolume` demands). A drive's identity on a Mac is its partitions' UUIDs, because Disk Arbitration's device path is the port. The imager writes to `/dev/rdiskN` (4× the buffered node), opened directly when the user owns it and through `authopen` otherwise; `fsync`, not `F_FULLFSYNC`, which raw devices refuse. Tested on disk images only. |
| 2026-12-15 | Disk Usage on APFS (MAC-D8): one APFS container is one filesystem for a one-filesystem scan, and the firmlinked folders under `/System/Volumes/Data` are skipped when the scan starts at `/`. Clones are counted once: whole copies share a clone id (the first one found counts it), a changed copy counts its private bytes; only files of 1 MiB or more are asked, one `getattrlistat` each. The rest of the container (other volumes, snapshots, metadata, purgeable space) is explained in words from the status bar, not drawn in the map, because macOS gives no per-folder sizes for it. Protected folders are refused by rule (path and SIP flags), before any prompt. |
| 2026-12-15 | Time Machine (MAC-D10): backups on a connected disk are browsed where macOS mounts them, and restored with `tmutil restore`, never over an existing item. Local snapshots are only listed: mounting one needs root. Built without a backup disk to test against (`spikes/mac-time-machine/RESULTS.md`). |
| 2026-12-15 | Open Claude Here, Open ChatGPT Here: two right-click items under Open Terminal Here (on items and on empty space), shown only when the desktop app is installed (its desktop entry on Linux, its bundle on a Mac), with the app's own icon. Claude opens a new Code session in the folder through its documented link `claude://code/new?folder=PATH` (Claude asks before trusting a folder from a link; a folder name that isn't UTF-8 is refused, since the link carries text). ChatGPT has no folder link (`codex://` takes none): on Linux it is started with `--open-project DIR`, which opens a new thread there (a bare path argument is ignored unless it is one of its document types); on a Mac `open -a ChatGPT DIR`, which it takes as a folder to add as a project (it declares `public.folder`). Both found in the apps' own code. Tried on Linux through `assistants::tests::opens_the_installed_apps` with both apps already running: each took the launch in its open window (Claude logged its second-instance link; ChatGPT loaded a new thread's composer). Not tried on the Mac, where `open` would send Apple events over ssh. |
| 2026-12-15 | Remote browsing backed by xsync: `xs://HOST[/PATH]` in Connect to Server (HOST a hosts.toml name or an ssh destination; no path shows the remote home). xs-rs gained a browse session, `xs-rs --browse` (crate `xs/rs/xs-browse`: STAT, LIST in batches, READ ranges, STATFS, CANCEL; byte names; errors as portable codes), started over ssh with the same private ssh config and shared connection as the xcalibur tools. xx-sys mounts it read-only through FUSE (`network/xs.rs`, sharing the SFTP mount's inode table and link rules), so previews, thumbnails and Open work unchanged: a listing's attributes answer the children's lookups for 2 s (and "no such file" for names it lacked), and reads go ahead in a window that doubles from 256 KiB to 4 MiB. Copies onto and off a mount run as xs transfers (`xs-rs -a --ignore-existing --no-fallback --progress=json -e <ssh -F private config>`) on an ordinary job card, never through the read-only mount; a name already at the destination is refused before anything runs, xs→xs and mixed selections are refused with a reason, and moves, links, rename, delete and new folder are left for later. Not built on xs-engine as a library: xs-engine depends on xx-image, so the job runs the `xs-rs` program (`$XXPLORER_XS_RS`, PATH, `~/.local/bin`). The remote needs an xs-rs with `--browse` (the lookup is: named program, xs-rs on PATH, `~/.local/bin/xs-rs`, `$XSYNC_REMOTE_PATH`; the C++ xs has no browse session). Linux only: a Mac has no FUSE (backlog-mac D7), so `xs://` doesn't parse there. Measured: Mac over Wi-Fi ssh, mount 0.38 s, home's 70 items listed and stat'ed 28 ms, 2 MB read 86 ms, 8 MiB pushed 0.51 s; loopback 500 entries listed and stat'ed 18 ms, 11 MiB read 90–160 ms. In the app (headless labwc, against the Mac): typed in Connect to Server, connected in 0.85 s; a photo pulled and a file pushed by Ctrl+C/Ctrl+V between panes; Delete says the volume is read-only. A push writes on the far side, where no watcher sees it, so when an xs copy onto a mount ends the panes showing that folder list it again (`shell::remote_folder_changed`). `xxplorer xs://…` also connects at launch. A killed xxplorer leaves its FUSE mounts behind (as SFTP does: no `auto_unmount`). |
| 2026-12-15 | SFTP on the Mac (MAC-N5, spike D7 in `spikes/mac-remote-fs/RESULTS.md`): a loopback NFSv3 server in xxplorer (`nessie-nfsserve` =0.4.4), mounted by the Mac's own NFS client with `mount_nfs` (no administrator, kernel extension or FSKit module; FSKit waits for a Developer ID, MAC-P4). `xx-sys/src/network/nfs_bridge.rs` keeps the FUSE mount's rules (stable ids that follow renames, links kept inside the folder, attribute changes never through a link, names as bytes); `sftp/nfs.rs` is the SFTP side. Mounts are soft (`timeo=10,retrans=3`) so a dead server answers with an error rather than hanging, sit in the user's private temporary folder, and are listed in the sidebar by server name. The export path and handle secret are random, but any account that reads the mount table can reach a mount, so a Mac shared between accounts exposes it while it is mounted. Tests: the bridge against a local folder, against OpenSSH's `sftp-server` on both systems, and over NFS from an in-process client (`nfs3_client`, Linux); an opt-in Mac test `tests/sftp_nfs_mac.rs` mounts a real server. Over ssh, macOS refuses to read network volumes, so the data path through the kernel client is checked only in the app. |
| 2026-12-15 | Wake and network changes on the Mac (MAC-N3) use the same share re-check as Linux (N9). Resume is `NSWorkspaceDidWakeNotification`; "the network came back" is an IPv4 address added to an `en` interface, read from a `PF_ROUTE` socket (no SystemConfiguration or Network.framework, and IPv6 address churn is ignored). A share that no longer answers is mounted again quietly (NetFS `NoUI`: the Keychain or guest, never a dialog nobody asked for), found by its mount-table source (`mounts::share_address`); xxplorer's own SFTP mounts keep the bar's Reconnect. A real sleep was not used for testing: the wake is simulated by posting the notification, and a dropped server by killing the SFTP server under a live bridge. |
| 2026-12-15 | SMB sign-in on the Mac (MAC-N4) is xxplorer's own sheet, as on Linux: NetFS is always called with `NoUI`, and a refusal (`EAUTH`, `EACCES`, `EPERM`) comes back as the sheet. Order: the address's user and a Keychain password for the host (found by item attributes, so no other item's password is read and the host matches in any case), else no sign-in (guest shares), else the sheet. Remember writes an internet password (`smb `, the host, the account, the port when it isn't 445) to the login Keychain after the mount works, so Finder and xxplorer find each other's. The system dialog stays only for a bare server (the share picker). macOS keeps an SMB session for some minutes after the last unmount and lets the next mount reuse it whatever password it is given, and briefly refuses a server that just refused it; xxplorer can't change that, and the opt-in test runs from a quiet start. |
| 2026-12-15 | Computers nearby on the Mac (MAC-N2): `xx_sys::nearby` browses `_smb._tcp` through `dns_sd` (libSystem, plain C, one shared connection on a thread of its own) and asks each machine's `_device-info._tcp` TXT record for its model, which picks the icon (`MacBook*` a laptop, other Macs a desktop, anything else, Samba's `MacSamba` included, a server). The address is the Bonjour name (`smb://FREYA._smb._tcp.local`), as Finder mounts it, so it survives the machine's address changing; clicking connects as Connect to Server does, which lists the shares. A machine is gone only when gone from every interface; this Mac (by its computer name) is left out. Only SMB for now: AFP-only machines and screen sharing come with MAC-N6. The model (`Neighbourhood`) is shared code so Linux's own browser (N13, through Avahi) can feed it later; on Linux nothing browses yet. |
| 2026-12-15 | WebDAV, AFP and Share Screen on the Mac (MAC-N6). `Protocol` gains `WebDav` (`http://`, `https://`) and `Afp` (`afp://server/volume`), parsed on a Mac only, as `xs://` is on Linux only; Linux is unchanged. Both mount through NetFS with MAC-N4's sign-in: a Keychain password for the host and that protocol (`smb `, `afp `, `http`, `htps`, so each protocol's passwords are its own, as Finder keeps them), else no sign-in, else the sheet (no Guest for WebDAV, no Domain outside SMB). An AFP server without a volume opens the system picker, as SMB does. A WebDAV folder is its whole path (`files on dav.example`). After a wake they reconnect by the mount table (`webdav` gives the URL, `afpfs` `//user@host/volume`). Share Screen: Bonjour also browses `_afpovertcp._tcp` (a machine with only AFP connects over AFP) and `_rfb._tcp`; a nearby Mac that shares its screen gets Share Screen… in its menu (a click when it shares nothing else), resolved to `vnc://host[:port]` at that moment, and `vnc://` typed in Connect to Server does the same. Both open the system's Screen Sharing through Launch Services. `xv` as the viewer is left for later: it isn't installed on the Mac, and its Bonjour name (`_xv._udp`) needn't match the machine's. |
| 2026-12-15 | Reconnect at login on the Mac (MAC-N7). Chosen in the sidebar: Connect at Login, a tick in the menu of a saved server or a mounted share (its address from the mount table), for SMB, NFS, AFP and WebDAV only, since SFTP and xs mounts live in xxplorer's own process. The addresses (never a password) are `login-servers` in xxplorer's settings folder (`xx_sys::login_servers`). At login a LaunchAgent, `~/Library/LaunchAgents/dev.xxplorer.Xxplorer.connect-at-login.plist` (RunAtLoad, Background, Aqua sessions only), runs the app's binary with `--connect-saved`, which `main` handles before anything else: no window, no GPUI. It mounts each listed share that isn't mounted already, side by side, as a wake does (the Keychain's password for that protocol, else guest; never asks), tries a failed one again every 5 s for a minute while the network comes up, writes what still failed to `login-failures`, and ends. The next window says it once in the status bar. Rejected: `SMAppService` (registering the app as a login item opens it normally, with a window; an agent service needs the plist inside the bundle) and a notification (it would ask for permission). The agent is written when the first server is ticked and removed with the last; each start rewrites it if the app has moved. A quiet reconnect (wake, login) now looks up the Keychain itself instead of hoping NetFS does. Linux's own (share backlog N15) is still open. |
| 2026-12-15 | SMB and NFS from the Mac against freya (MAC-N1); `xx-sys/tests/shares_mac.rs`, ignored, nothing written to any share. **Guest:** NetFS never tries a guest by itself, so a guest share asked for a sign-in; an address that names no user now tries a guest first, then no sign-in at all, then the sheet (as GVfs does). Guest goes first because macOS turns a server away for a while after it refused an attempt: with the refused no-sign-in attempt first, the guest one failed too, and repeated runs kept freya's real `tmp` share refused for over five minutes. **Share list:** `smbutil view -g` (or `-N` as the address's user) lists a server's shares for xxplorer's own picker, as on Linux, falling back to the system picker when it can't (a sign-in, or an address with a port, which `smbutil` ignores and would list port 445 instead). **NFS:** the export list is asked first, as on Linux, so an unexported folder says so; a refused mount gets Linux's wording. freya's exports are `secure` (Linux's default), which takes only privileged ports, and a Mac's user NFS mounts don't use one, so the Mac (Finder too) is refused until an export says `insecure`; xxplorer says exactly that, though NetFS takes about 75 s to give up. **Dropped server:** a throwaway Samba on freya, paused with SIGSTOP (by its pid file: a `pkill -f` on its config path also froze the shells naming that path, the test's own included). With it paused, a lookup was left waiting and given up on at its 3 s deadline, the volume list took 10 ms (`MNT_NOWAIT`), free space and a listing came back empty within theirs (`xx_core::worker::within`, shared with Linux), and once resumed the share answered in 8 ms. Guest refusals seen during these runs are MAC-N8, below. |
| 2026-12-15 | Guest remounts refused (MAC-N8) are an artifact of testing over ssh, not a bug. For some minutes after one login session has mounted a server's share as a guest, macOS's NetAuth refuses guest mounts of that server asked for from another session: it connects, then gives up before signing in (`OpenSession failed 80`, and the server logs no sign-in). Every ssh command is a session of its own; from one session, two separate processes mounted, ejected and remounted freya's guest share with no refusal, and a new ssh session was refused at once. The app, Finder and the login item all live in the one desktop session, so a person never meets it. Not chased further: it is macOS's rule, and the only way round it from another session would be signing in. `tests/shares_mac.rs` says to run from one ssh command and names the cause when a guest mount is refused. The earlier guesses (a refusal or an unmount making macOS turn the server away) were wrong, and the comment and the five-minute wait built on them are gone. Also seen: ejecting a share within a second of mounting it can fail ("Unmount failed") while Spotlight looks at the new volume; a second try works. |
| 2026-12-15 | Follow-ups from MAC-N1. **A refused NFS mount says so at once:** before the Mac mounts, `xx_sys::nfs::would_mount` asks the server's MOUNT for the folder from an ordinary port, as a Mac user's NFS mount asks (it runs without root, so it can't use a privileged one), and releases it again (UMNT) when granted. A refusal (a `secure` export, or hosts that leave the Mac out) comes back in 10–50 ms; freya's took 75–197 s through NetFS. A server that doesn't answer MOUNT is left to the mount. **Cancel:** while a connection is pending the status bar has Cancel beside the notice. NetFS can't be called back, so Cancel stops waiting: the attempt's number goes up, its late answer is dropped, a share that mounts after all stays in the sidebar, and another connection may start. **Open With:** copies of an app with the same version (one installed, one on a disk image) also get where they are: "Claude Duet (1.261214, in Applications)" and "(…, on Claude Duet)". |
| 2026-12-15 | Redo (V15). An Undo that finishes notes what it did in `redo.json` beside the journals: what it put in the Trash (undoing a copy, link, new item, compress or extract), what it brought back (undoing Move to Trash) and what it moved back (undoing a move or rename; New Folder with Selection's emptied folder is noted too). Redo checks every step first (the Trash item is still there and unchanged, the item is as Undo left it, the name it takes is free) and changes nothing if one fails, naming what changed. Then it brings back, trashes or moves (an ordinary move job), and records that for Undo, so Ctrl+Z takes a redo back. An item Redo brings back from the Trash is recorded with what is inside it, as Undo of a copied folder refuses contents it has no record of. One level only: the last Undo, until anything newer finishes (its journal's completion time is later than the note's); another Undo replaces the note. A conversion isn't redone (its originals and outputs swap places; converting again is clearer), and an Undo that was interrupted and finished later can't be redone; both say so rather than redoing an older Undo. Keys: Ctrl+Shift+Z, ⇧⌘Z on the Mac (`docs/mac-keys.md`), Edit ▸ Redo (named as Undo is), the palette; the notice offers Undo, as UI-32's do. |
| 2026-12-15 | Set as Wallpaper and Print… (V16), Linux only. **Wallpaper:** one picture (the types Plasma's image wallpaper shows), on Plasma (`XDG_CURRENT_DESKTOP` has KDE) with `plasma-apply-wallpaperimage` on the PATH; it sets every screen, as Dolphin's does. Not shown when an installed service menu for the type runs that tool or has an action named for wallpapers, so there are never two rows. Plasma's own Set as Wallpaper in Dolphin is a KFileItemAction plugin, which xxplorer doesn't load, so it can't duplicate. **Print:** one PDF, picture (JPEG, PNG, GIF, WebP, BMP, TIFF) or text (anything that is text/plain) file, through `org.freedesktop.portal.Print`: PreparePrint shows the desktop's dialog, then Print sends the document with its token. Never CUPS directly. The KDE portal passes the bytes on unchanged to `lpr`, or writes them unchanged for Print to File, and the spec expects PDF, so pictures and text are laid out as a PDF on the page size, orientation and margins chosen in the dialog (`xx-sys/src/print/pdf.rs`, a small writer, no new PDF library). A picture: upright (EXIF), centred, at 96 pixels per inch and shrunk to fit, never enlarged; a JPEG is embedded as it is, anything else on white. Text: 10 pt in fontconfig's monospace TrueType font, embedded whole with a ToUnicode map so a PDF printed to a file can be searched; tabs every 8 columns, wrapped at the margin, a form feed starts a page; characters that font lacks print as its missing-glyph box (no per-character fallback yet); over 8 MB is refused. A PDF goes as it is. One file at a time: the portal has one dialog per document. The dialog has no parent window (GPUI gives no xdg-foreign handle). |
| 2026-12-15 | Folder sizes (S4). `[files] folder_size`: `items` (the default, as Dolphin's), `size` or `none`; in Settings ▸ View beside sorting, where Dolphin has it too. It decides what a folder shows in the Size column (which showed a dash before) and on the icon view's line (which always counted before; `none` now counts nothing, saving the reads on slow disks). **Sorting by Size uses what is shown:** bytes first in both directions (files, and folders whose size is known, mixed), then item counts (folders, after the files), then rows showing nothing; the two kinds are never compared with each other. **Sizes:** the whole tree, apparent bytes, through `xx_du::total_size` one folder after another; links are not followed and other filesystems inside are skipped, as in Properties. No depth limit (the settings backlog suggested `size_depth = 3`): a depth-limited total is a wrong number, and here the walk is in the background and stops when the folder is left (the listing's cancel flag); a partial total is never shown or kept. Cached in memory for the session, per folder, until the folder's own modification time changes; a file growing deeper inside doesn't change that, so F5 forgets the sizes under the folder and measures again. Folders on network mounts (NFS, SMB, FUSE, so sshfs and xs:// too) are measured only when Thumbnails on shares (`[previews] remote`) is on; item counts are one directory read and are made everywhere, as before. |
| 2026-12-15 | Drives on the Mac, story by story (MAC-E2, E3, E4, E9). **Kinds (E3):** `Volume.media` is guessed from what the system says about the whole drive: udisks2's `ConnectionBus`, `Media`, `MediaRemovable`, `Optical` and loop devices; Disk Arbitration's protocol, medium kind, model and removable media. A stick is removable media on USB, an SSD isn't (measured: the WD Passport here reports `MediaRemovable` false); an SD card is the SDIO/Secure Digital bus, `flash_*` media, or a reader's model. Time Machine disks come from `tmutil destinationinfo` and `Backups.backupdb`, asked only when the volume list changes, as Disk Arbitration has no APFS roles and Time Machine's settings file is closed to apps. The MacBook's SD slot is internal, so its cards were listed as internal disks; removable media now counts as external. A drive's own icon is its `.VolumeIcon.icns`, drawn by macOS. **Pulled out (E2):** nothing new in the copy engine, which never names a file before it is complete; `tests/pulled_drive.rs` proves it with a force-detached exFAT image both ways, and the job card names the drive. **Read-only (E9):** `Volume.read_only` from the mount (`MNT_RDONLY`, `ro`); the Mac's sealed `/` never counts. A copy onto it, or a move off it, is refused when it is queued; new items and drops say so first. Linux, LUKS and LVM partitions on an external drive are listed on a Mac by partition type, can't be opened, and can be ejected. **Import (E4):** a headless engine in `xx_ops::import`, shared with phones later (PH4). A ledger of JSON lines in the state folder knows each file by card name, path, size and date; a file already at its destination with the same bytes counts as imported, so a crash between copying and noting costs nothing. Copies go under a hidden name, are flushed, read back and compared with the card, then named without replacing anything; a name taken by another photo gives the whole group " (2)". Deleting from the card is per file, only after comparing, and photos imported earlier are deleted only where their copies still are under their own names. The date is the photo's EXIF date (xx-meta), else the file's. Offered for a drive or a folder with `DCIM`; settings aren't remembered per card yet. |
| 2026-12-16 | macOS themes, dark and light, from the canvas's "Browse · macOS native" boards (Finder on Tahoe). Two more kit schemes (`Scheme::MacDark`/`MacLight`, `macos-dark`/`macos-light`), so a picked appearance stays put as Blackbird's two do; System still means Dark or Light. **Colours:** the boards' (a #1e1e20 or white window, a #2a2a2d or #f0f0f3 sidebar, white or black at 3.5–16 % for stripes, controls and selections), except the selection: AppKit's selected-content blue (#0058d0, #0063e1) instead of the boards' #0a84ff/#007aff, which give white text 3.6 and 4.0:1; those are the focus ring, and links are the boards' #4aa3ff and #0068da. Every pair keeps AA, as the kit's test checks. **Shape** (`Palette::mac`): the sidebar is a rounded card inside the window on every system (it already was on the Mac), the content sits on the window, the navigation buttons, view switcher and Share/More are capsules, the search field round-ended (as far as mkit's field lets it: its own corners still show inside), tabs equal in a rounded tray, list rows 24 px (`Rows::Mac`), striped and rounded; a selected item is blue with white name and details and no bar, folders on the column path grey, sidebar rows grey with the icons tinted. **Fonts:** the system's on a Mac (`.SystemUIFont`, Menlo), Inter and OpenMono elsewhere. **Accent:** the default accent setting's red is skipped, as in Dark, so the blue shows until a colour is picked; "Follow Plasma", when picked, applies; on a Mac the system's accent does. Not done: the boards' folder title in the header (the breadcrumb stays), the info pane's tags and quick actions, and traffic lights on Linux (Plasma's window buttons stay). |
| 2026-12-16 | macOS archives (MAC-Z1 to Z4) and HDR labels (Z6). **Z1:** libarchive 3.8.10 is built into the Mac binary (D8), because Apple's 3.7.4 can't read RAR5: `scripts/fetch-libarchive.sh` fetches the release Martin Matuska signed, pinned by SHA-256, into the git-ignored `third_party/`, and `xx-archive/build.rs` builds it with CMake, static and read-only, with Homebrew's prefixes ignored. The SDK has libraries but no headers for zstd and liblzma, so those come from `zstd-sys` and `lzma-sys` (`static`), already in the lockfile; the build fails if CMake drops any compression library, since libarchive would quietly shell out to a program. Without the source a Mac build links the system's and warns; `bundle-macos.sh` makes that an error and refuses a program linking Homebrew. Linux still links its own. **Z2:** metadata is folded back after a member is staged, not by libarchive's disk writer: libarchive's zip reader on a Mac (and Linux) takes `__MACOSX` in and hands each member its AppleDouble blob, which is written into the stage as Finder's zip has it; the same step reads `._` files beside items and a tar's pax attributes. libarchive's tar reader would take any `._x` member as the next member's metadata, losing a real file of that name, so on a Mac it is told not to (its own comment calls this the better way); a `._` file is folded only if it is AppleDouble and its item exists, and kept with a warning if macOS refuses an attribute. Linux keeps extracting `._` files as they are. Compressing: zip only gets "keep" (Finder's layout, read back by `ditto`) or "for other systems" (no `.DS_Store`, no AppleDouble `._` files); tar is unchanged. **Z3:** the archive's `com.apple.quarantine` value is copied onto every extracted item, links excepted, as Archive Utility does; a disk that keeps no attributes gets a warning, not a failure. **Z4:** `.aar`, `.xip` and `.pkg` go to `aa`, `xip` and `pkgutil --expand-full` on a Mac, through the external-tool path; for `.xip` and `.pkg`, `pkgutil --check-signature` runs first, an unsigned package is said to be one, and a broken or untrusted signature stops the job. `.dmg` contents without mounting were left: nothing on a clean Mac reads them. **Z6:** measured that Homebrew's FFmpeg 9.0.2, told to tag an HLG encode, writes a `colr` box saying "unspecified" and then reports the transfer as unknown, though the HEVC stream says HLG (passthrough copies keep it). The probe now fills colour FFprobe leaves out or calls unknown from the `colr` box, else from the stream's SPS (VUI), as AVFoundation does; FFprobe's real values still win. Not done: MAC-Z5. |
| 2026-12-16 | Convert without Homebrew (MAC-Z5, D9). Each native route is used only when its Homebrew counterpart is missing, and runs as a child process like FFmpeg and libvips, so a bad file can't crash the app and a job can be cancelled. **Photos:** `sips` was tried first and rejected: it copies metadata it can't strip (it kept "Adobe Photoshop" as the software), so a private copy would leak. Instead `xx-imageio`, a small binary of `xx-convert` shipped in `Contents/MacOS`, calls ImageIO directly: pixels are turned upright (orientation 1), EXIF/TIFF, GPS, IPTC and an embedded thumbnail are kept only by category, the colour profile always; an upright image wanted whole is decoded as it is, keeping its depth. Its `--formats` asks ImageIO what it can write, so AVIF appears only where macOS writes it. **Movies:** `avconvert` from /usr/bin, measured on macOS 26: progress as percentages on stdout, `--start`/`--duration`, size presets that never enlarge, a metadata filter on by default, ProRes only in `.mov`. Without FFprobe, a movie's duration, size, codec and colour are read from its own boxes (`mp4_colour::movie`). A height limit picks the largest preset box that fits it; anything avconvert can't do is refused with the reason, so a setting is never quietly ignored, except the quality value, which avconvert's presets set for themselves. These encoders appear as "<chip> · AVFoundation" hardware (device `avconvert`). **With FFmpeg:** VideoToolbox H.264, H.265, H.265 10-bit and ProRes 422 are probed like NVENC and listed as "<chip> · VideoToolbox" (device `videotoolbox`); the 0–51 quality slider is mapped onto VideoToolbox's 1–100 (higher better), HEVC takes no level (FFmpeg's encoder has none), ProRes ignores the rate and uses the standard profile in 10-bit 4:2:2. **MOV** is a fourth container, following MP4's audio, subtitle, title and fast-start rules (plus PCM copy). Not tried: a Mac that really lacks Homebrew (the tests restrict the search path), Intel Macs (VideoToolbox's `-q:v` needs Apple silicon). |
| 2026-12-11 | On macOS, package directories open through Launch Services. List, icon, and column views use **Show Package Contents** for deliberate navigation into a package. File operations and scanners keep the directory type. |
| 2026-12-11 | M9 uses the pinned GPUI AppKit backend with system font support. Package xxplorer, xxdu and the thumbnail helper in a locally signed app bundle. Launch Services delivers file-open and reopen events. Use AppKit file URLs and Cmd+Option+V for moving pasted items. Use descriptor-relative Darwin filesystem calls and APFS no-replace rename in the existing journal. Keep xxplorer’s recovery records for Trash until a Finder-backed implementation can preserve undo. See [the macOS port notes](docs/port-macos.md). |
| 2026-12-11 | Standalone Disk Usage forwards scan flags and byte paths to its running instance. Filesystem and exclusion overrides bypass the root-only scan cache. |
| 2026-12-10 | XS-DD uses the same headless `xx-image` write, sync and readback pipeline as the Disk Imager. The CLI supplies an `xc-core` streaming decoder and checks local Linux devices. The desktop app keeps its existing decoder and UDisks flow. |
| 2026-11-22 | Rust + GPUI (`gpui-pre =0.3.5`) + mkit @ `7d4511a`; Linux/KDE Wayland first; Dolphin parity defined by §5; design source = `design/` (from the claude.ai canvas). |
| 2026-11-22 | M0: file clipboard on ext-data-control; drag out/in on stock gpui-pre; list/icon views on custom `uniform_list`; watcher batches merged; default-app opens via `open_url`. |
| 2026-11-22 | M1: FileManager1 is claimed only on request (`--claim-file-manager1` / install `--default`), never silently, because Dolphin owns it on the owner's desktop; D-Bus `Locations` is the e2e test hook; e2e runs on a private bus with no service dirs. |
| 2026-11-22 | M2: Store byte-safe view properties in `$XDG_STATE_HOME/xxplorer/views` until the session database is introduced. A global override preserves existing per-folder settings. Details keeps Name flexible and persists optional column widths and order. Column view stores separate widths for the first pane and subsequent panes. System icon preference applies across folders and restarts. |
| 2026-11-22 | M3: Store ordered window and tab state transactionally in `$XDG_STATE_HOME/xxplorer/state.sqlite`, with paths as BLOBs and writes on one background worker. The workspace uses a shared toolbar and sidebar for the focused pane, individual pane listings and status bars, and the mkit split divider. Closed inactive tabs release their pane state, and background tabs release directory watches until selected. |
| 2026-11-22 | M3: Split-pane copy stages an archived item on the destination filesystem, syncs it, and publishes with Linux no-replace rename. Same-filesystem moves use a no-replace rename. KIO was ruled out for transfers after the raw filename probe in `spikes/m3-transfer/RESULTS.md`. |
| 2026-11-22 | M5: Zoomable Quick Look renders (up to 4096 px) are not a freedesktop flavor, so they live in `~/.cache/xxplorer/full`; the shared cache holds only spec flavors. Thumbnails written by KIO lack `Thumb::URI`, so a missing URI is accepted (the file name is already its MD5). Syntax highlighting uses syntect with the pure-Rust regex engine (no C dependency); Markdown uses pulldown-cmark without raw HTML. Real-input checks that would type into whatever window has focus run on a private headless labwc, not the owner's live KWin session. |
| 2026-11-22 | M2: mkit's ContextMenu gains separators, leading icons, destructive rows and `min_width` (spec first, then implementation, in `third_party/mkit/registry/context-menu`); xxplorer builds against it through the local `[patch]` of §2.1 until the change is merged upstream and `MKIT_REV` is bumped. The workspace excludes `third_party` so that patch resolves. |
| 2026-11-22 | M5: Thumbnails are generated only in a per-file helper process (`xxplorer-thumbnailer`, next to the main binary) under rlimits that external thumbnailers inherit; the UI process never decodes untrusted image data and only displays cache PNGs. Installed freedesktop `.thumbnailer` programs cover video/PDF/office instead of linking ffmpeg or poppler. The cache URI escaping follows GLib/KIO rather than the `url` crate so entries are shared with Dolphin. |
| 2026-11-22 | M4: A folder merge is a child job, not a recursive mode of the parent: the parent records the folder as skipped and the contents are planned as a new job into the existing folder, so merged items reuse staging, conflict review and undo unchanged. The free-space check uses allocated blocks (sparse files aren't refused) and skips same-filesystem copies on btrfs/XFS, which reflink. |
| 2026-11-22 | M4: Use a native local transfer engine with byte-preserving paths and append-only job journals under `$XDG_STATE_HOME/xxplorer/jobs`. Sync each completed staged file and its parent before recording a recoverable checkpoint. Publish with no-replace rename by default. For a confirmed non-directory overwrite, recheck the displayed entry's identity and exchange it with the completed staged copy. Cross-filesystem moves verify the published copy and quarantine the original before beginning source removal. Keep file clipboard ownership on a dedicated Wayland data-control connection. |
| 2026-11-22 | M6: Properties checks the displayed entry's identity through a Linux file handle before changing attributes. Checksum and folder-size work is cancellable and runs off the UI thread. MIME defaults are atomically written to the active user preference file. KDE service menus reuse the Desktop Entry launcher and pass local filename arguments as raw OS strings. |
| 2026-11-22 | M6: Use in-process Rust archive codecs, device-local staging, and journaled no-replace publication. Restart partial codec work from the beginning and reuse fully staged output. Undo verifies children before moving an extracted folder to Trash. |
| 2026-11-22 | M6: Mount SMB through GIO and the GVfs FUSE bridge. Use russh and a private read-only FUSE mount for SFTP until remote writes can meet the operation engine's durability requirements. Save server addresses in KDE Places after a connection succeeds. |
| 2026-11-30 | Polish B11: the missing Dolphin menu entries are in, placed by `design/ContextMenu.dc.html`'s groups. Open in new window sits in the open group beside Open in new tab and opens each selected folder through `open_window`. Other application… ends the Open with submenu, which now always exists, and opens a dialog with an mkit `Select` over `AppIndex::all()` (launchable, not hidden or NoDisplay, by name). Link to file or folder… and Link to location (URL)… end New file. They go through `UndoHistory::make_link` and `make_url_link`, which build the symlink or the `Type=Link` desktop file in a private stage and publish it with `RENAME_NOREPLACE`, like other new items, so an existing name is never replaced and Ctrl+Z trashes the new item. Select all / Invert are deliberately not added to the item menu: Dolphin's item menu doesn't have them, only its background menu, which ours matches. File dialogs now render through the overlay wrapper so a Select's list paints above them. |
| 2026-11-30 | Polish B18: GPUI 0.3.5's `CursorStyle` has no progress or wait shape, so "busy cursor while a folder loads" became an in-view busy strip: `load()` clears `Shell::slow_load` and arms a 300 ms timer (`SLOW_LOAD`) that sets it only if the same load (generation) is still running; `render_content` overlays an indeterminate mkit `Progress` at the top of the view while loading and slow. Drag cursors: GPUI ignores element cursors during a drag, so the pane's `on_drag_move::<DragFiles>` and `on_modifiers_changed` call `Shell::update_drag_cursor`, which picks a cursor with the pure `drop_cursor(paths, target, ctrl, shift)` (target = the spring-loaded hover target, else the pane's folder) and sets it through `set_active_drag_cursor_style`. Mapping follows Dolphin: no modifier → `ContextualMenu` (a drop asks), Ctrl → `DragCopy`, Ctrl+Shift → `DragLink`, Shift → `Arrow` (GPUI has no move cursor), dropping into the files' own folder or into themselves → `OperationNotAllowed`, Trash → `Arrow`. The e2e makes one folder slow without test hooks in the app: strace's path-filtered `-P DIR -e inject=getdents64:delay_enter=…` delays only that folder's directory reads. Resize cursors were already present on every resizable edge; the KWin look is not checked yet. |
| 2026-11-30 | Polish B19–B21. B19: `xx_core::history::History` replaces the pane's two path stacks. Each `Visit` keeps the folder's `PaneView` (selected paths and scroll offset in logical pixels), taken as you leave it. Back and Forward reload with that view: the selection is applied as items stream in, and the offset is set on the list's scroll handle once listing ends (clearing the "back to top" `load` queued), because GPUI clamps an offset beyond the content laid out so far. While an offset is pending, selecting doesn't scroll to reveal. A tab shown again reloads with the view it had. The workspace saves each pane's view with the session: a new `session_pane` table, created if missing so older databases load, with the selection's byte paths joined by NUL. Panes report changes through `PaneEvent::ViewChanged`, at most every 400 ms (scrolling is noticed at render), so the saved state is at most that old at quit. Column view's per-column scroll isn't restored. B20: `about.rs` builds the About dialog (icon, version, commit from `build.rs`, licence) and a shortcuts sheet from the live keymap (`cx.key_bindings()`), keeping only `xxplorer::` actions and mapping them through a curated table; a test lists any bound action the table misses. Both are workspace dialogs like Settings, opened from More or with Ctrl+? (`ctrl-?` and `ctrl-shift-/`). The commit is read at build time and the build reruns only when HEAD or its branch moves, not on index changes. B21: hidden-folder completion only after "."; Esc clears the selection, then the filter (the reverse of before); Ctrl+click on a place opens a background tab; a double click on the tab bar's empty space opens a tab. Check: `scripts/e2e/polish-b19-b21.sh`. |
| 2026-12-01 | Open with ▸ shows each application's icon (owner request). mkit's context menu gained `MenuItem::image(path)`, a full-colour PNG or SVG file drawn untinted with `img()` in the icon square; `MenuItem::icon` stays for tinted asset SVGs. It is a local, uncommitted change in `third_party/mkit` (registry/context-menu, spec updated) under the existing `[patch]` until it goes upstream. `IconTheme` now indexes the Applications context too, and `IconTheme::app_icon` resolves a desktop entry's `Icon=`: an absolute PNG/SVG path as is, else a theme name (a stray extension is tolerated), else `<data dir>/pixmaps`; XPM is skipped because it can't be drawn. Apps without a usable icon get the theme's `application-x-executable`. The icon theme now loads in the background at startup for every icon style, not only System; until it has loaded, the submenu shows no app icons. Check: `scripts/e2e/open-with-icons.sh`. |
| 2026-12-01 | Settings backlog (owner request): `docs/settings-backlog.md` lists 41 items (S1–S41) to bring the settings pane to Configure Dolphin and Explorer Folder Options parity, prioritised P1–P3 like the polish backlog. Ground rules: every setting is a `config.toml` key through `xx_core::config`, applies live, defaults to Dolphin's behaviour, and follows Plasma where Plasma has a global. Per-folder state stays in the views file. Trash limits use `ktrashrc` and service-menu choices use `kservicemenurc`, so Dolphin and xxplorer share them. Hidden items (S1) come first: a remembered Ctrl+H, `.hidden`, hidden-last sorting, hide patterns, and an option to keep dot-folders hidden while dotfiles show. |
| 2026-12-01 | Theme "Dark with light files" (owner request; `theme = "dark-chrome"`, `XXPLORER_THEME=dark-chrome`). The sidebar, header, tabs, status bar, menus and dialogs use shadcn dark, and mkit's `Theme` global stays dark. The file views use `theme::light_files`, metal light on a light grey (#d2d3d8, a step darker than the first try at #dcdce0) with darker muted text so it keeps 4.5:1 contrast; white glared beside the dark chrome and lost the bundled icons' cream pages. They get it through a second palette: `theme::content_palette`, the same as `palette` in every other theme. That covers the list, icon and column views, their headers, empty states, the Trash and message bars, the F11 inspector and the column view's preview. Both palettes take the accent, and the System icon style and the text preview's highlighting follow the content palette. mkit components drawn inside the file views read the one global theme, so they stay dark: the in-place rename field and the loading strip. Fixing that needs a per-subtree theme in mkit. |
| 2026-12-01 | Settings S1, hidden items. `xx_core::hidden` holds `HiddenPrefs` (the `[files]` keys `show_hidden`, `remember_hidden`, `hidden_folders`, `honour_hidden_file`, `hidden_last` and `hide_patterns`), `HiddenRules` (compiled; globs through the `glob` crate, already in the lockfile) and `HiddenStore` (Ctrl+H choices in `~/.local/state/xxplorer/hidden`). A name is hidden if it starts with a dot, is listed in `.hidden` (unless that's turned off) or matches a pattern. Ctrl+H shows hidden items, except dot-folders under `hidden_folders = "hide"`. The choices are kept outside the views file because folder mode seeds new folders with the last-used view settings. A choice equal to the setting is forgotten, so the folder follows later changes to the setting. Listings, watch events, folder item counts and every column of column view use the same rules. Hidden-last sorting sits in `SortSpec::cmp_hidden`, after folders first. Panes observe the `xx_ui::hidden` global and relist only when what they show changes. Settings gained a "Files & folders" section, and the pane is 480 units tall, scrolling only in a window too short for that. The B13 and B27 e2e scripts' dialog coordinates were updated, since the B13 ones predated the Icons row. Check: `scripts/e2e/settings-s1-hidden.sh`. |
| 2026-12-01 | Disk Usage (owner request): a treemap-first disk space analyser, planned in `plan-ncdu.md`. A headless `xx-du` crate holds the parallel scanner, the compact node arena, the squarified treemap layout, a cushion renderer that writes an RGBA buffer, file-type classes, and ncdu JSON import and export. The UI is a self-contained `xx-ui/src/diskusage/` module that opens as a tab kind (`TabContent::DiskUsage`). A standalone `xxdu` binary in the `xxplorer` crate has its own app id, so the GPUI-only-in-xx-ui/xxplorer rule holds. Deletes go through `xx-ops` and re-stat the target first. Current milestone there: D0 (spikes). |
| 2026-12-01 | Disk Usage D0 spikes done (`spikes/du-scan`, `spikes/du-treemap`). The scan uses `getdents64` + `statx` on `min(32, 2 × CPUs)` threads and matches ncdu `-t16` (11.7 M items on ext4/NVMe in about 22 s). ZFS on NVMe flattens at ~250 k items/s, and the cold ZFS HDD pool runs at ~7 k items/s, so cached scans are essential. Nodes take 62–67 bytes each, so there's no small-file aggregation. "One filesystem" means one ZFS pool or btrfs filesystem, because every dataset has its own `st_dev`. Cancel is checked per entry. The treemap is a cushion image rendered in 8 bands (25 ms at 2×), drawn with `paint_image`; GPUI quads cost 1–2 µs each, so they're only for overlays. Layout stays under 5 ms and hit-tests take 0.08 µs even at 5 M files. On the owner's 144 Hz KWin display the image path holds 144 fps with no dropped frames, even with a new image uploaded every 250 ms; KWin throttles an inactive window to about 29 fps, which first looked like a GPUI cost. Current Disk Usage milestone: D1. |
| 2026-12-01 | Disk Usage D1 done: `crates/xx-du` (headless) and a headless `xxdu --export/--import/--compare` in the `xxplorer` crate. `/usr` exports identical to `ncdu -x -o` (533,964 items). `/mnt/nvme` scans at 590 k items/s with 64.3 B/node. Every §3.7 fault is tested through an injectable `Fs` trait. The data model changed from the plan: 40-byte nodes with own sizes, a 32-byte folder table with live totals, and a shared child-index list instead of contiguous children (ncdu imports and rescans can't keep children contiguous). Hard links follow ncdu's rule: a folder counts an inode once however many links it holds. Current Disk Usage milestone: D2. |
| 2026-12-01 | Extract plan (owner request): `plan-extract.md`. Reading moves to the system libarchive, which pacman depends on, so it's always present on Arch. It covers 7z, RAR4 and RAR5, zip, every tar compression, single-file compression, deb, rpm, cpio, iso, cab, lzh and xar through one streaming interface, so `xx-ops` keeps one set of safety checks and M6's staging, journal and no-replace publishing. `7z` and `unrar` are fallbacks for encrypted 7z and RAR, writing only into staging, with passwords never on argv. Compress keeps the Rust writers. The UI is a modal dialog with a progress bar and a black, verbose console whose colours are new `console.*` theme tokens. Not started; E0 (spikes) first. |
| 2026-12-01 | Extract E0–E4 done (`plan-extract.md` §11 has each outcome). Reading is `crates/xx-archive` (hand-written libarchive bindings, formats enabled by name, a per-thread UTF-8 locale) behind `xx-ops`' staging and journal. E4 decisions: the 7-Zip fallback came forward from E5 because encrypted 7z needs it; it writes only into the job's staging, gets the password on stdin (a test reads every `/proc/<pid>/cmdline` while it runs), and the staged tree is re-checked with the in-process rules before publishing. Extract Selected's member list is journaled in `Recipe::Extract`, so a resumed job extracts the same members. Extract To… never merges into an existing folder yet (no "Existing files" choice); encrypted and split RAR are untested for lack of a RAR writer. |
| 2026-12-01 | Extract E5 done except the owner-approved KWin run. The `[archives]` settings (`xx_core::config::ArchivePrefs`) got their own Settings tab, Archives, because Files & folders is full. `publish_damaged` applies only where members carry their own checksums (zip, 7z, RAR): a damaged member is dropped and listed, and the rest publishes. A broken stream (tar.gz) still publishes nothing, because whole-stream checksums can't tell which members are good. `extract_here = "flat"` waits on merge publishing. Extract Here, Extract To… and Test Archive are actions with no default keys, ready for `keymap.toml`. |
| 2026-12-01 | Extract RAR coverage without a RAR writer: the tests generate encrypted (AES-256, PBKDF2-HMAC-SHA256) and multi-volume RAR 5, and RAR 4 volumes, from the RAR 5.0 technote, checked against `unrar` and 7-Zip. They use test-only `aes`, `cbc`, `pbkdf2` and `sha2`, at versions already in the lockfile. unrar is confirmed to read the password from stdin. Real 7z archives (2.55 GB) pass Test Archive and extract byte-identical to 7-Zip through `xx-ops`' `archive-check` example. Still open: the KWin GUI run and a real RAR, both waiting on the owner. |
| 2026-12-02 | Extract: "not an archive" from libarchive now also tries 7-Zip (when allowed and installed), because libarchive only finds the signature at offset 0 and real `.cbr` comics with a stub before it failed. 7-Zip's "cannot open as archive" maps back to `NotAnArchive`. The first KWin run was stopped: the owner's browser had focus when the script pressed Enter, so real-input runs need an idle desktop. |
| 2026-12-02 | Trash folders are accepted when they're owned by the user and not writable by group or others. Previously they also had to be unreadable by others (`mode & 077 == 0`). KIO and GIO leave `~/.local/share/Trash` at 0755, and xx-ops refused it: Move to Trash did nothing, and the only sign was "Trash folder is not private" in the status bar. A world-writable Trash is still refused, with a message naming the folder. Covered by `trash::a_readable_trash_is_used_and_a_writable_one_refused` and `scripts/e2e/trash-move.sh`. |
| 2026-12-02 | Disk Usage D2 done (`plan-ncdu.md` §13). A disk usage tab is a `Tab` with an optional `DiskUsageView`, not a new `TabContent` enum: its hidden file pane stays at the scanned folder, so the ~40 places that assume a tab holds panes keep working, and navigating that pane turns the tab back into a file view. Snapshots (tiles, flat image, list rows) are built on the scan thread from the live `&Tree` during a scan, so the tree is never copied, and from an `Arc<Tree>` afterwards. The scanner's first progress report moved to 40 ms to meet the 100 ms first-map budget. |
| 2026-12-02 | Disk Usage D3 done (`plan-ncdu.md` §13). Map colours are data colours in two sets, for dark and light map backgrounds, chosen by the theme of the file views. Tests prove ≥ 3:1 against every theme's resolved background and ΔE ≥ 12 between classes. High contrast draws flat. Plasma's `AnimationDurationFactor` is now read; 0 turns the zoom animation off. Golden images live in `crates/xx-du/tests/golden` and are regenerated only on purpose (`XX_DU_BLESS=1`). |
| 2026-12-02 | Disk Usage D4 done (`plan-ncdu.md` §13). Acting on a scan is guarded by `xx_du::verify`: kind, mtime, file length and folder device must match a fresh `lstat`, since the tree has no inode per node. Trash uses the same `UndoHistory` as file views, so Ctrl+Z works in either. The tree drops only paths that are verifiably gone. The scan cache is an ncdu export plus zstd under `~/.cache/xxplorer/du/`, shown with its age and never rescanned automatically. `Tree` is now `Clone`, so updates during a background build copy on write. |
| 2026-12-02 | Disk Usage D5: `xxdu` is a binary of the `xxplorer` crate, so the GPUI rule holds. It has its own app id and D-Bus name, `dev.xxplorer.DiskUsage`, with `Analyze` and `Locations`. It reaches the file manager only through `org.freedesktop.FileManager1`, so it works with Dolphin too. `xxdu --import` now opens a window; the old text summary is `--summary`. Installed 2026-12-02; it launches from KRunner as its own app and scanned the owner's 1.6 TB home in 74 s. The legend's counts wrapped, so counts are now short ("438 k files"). Show in xxplorer, clicked on KWin, revealed the file in the default file manager (Dolphin there). D5 is done. |
| 2026-11-30 | Kind icons (owner request): two bundled colour icon sets, Flat paper and Soft 3D, chosen from five generated styles (Flat paper, Soft gradient 3D, Frosted glass, Duotone line, Matte clay; sheets in `assets/kind-icons/reference-sheets`). Each set has 86 icons named after freedesktop/Breeze icon names (folders and the XDG user directories, trash, drives, documents, media, archives and packages, executables, code and data, keys, fonts, 3D, fallbacks). They were made with nano-banana-2 image-to-image through Meshy, one icon per task with background removal, using crops of the style's sheet as references; then they were reviewed, failures regenerated, and trimmed and centred (`scripts/icons/`; the 512 px masters are in `assets/kind-icons/<set>/512`). They carry no brand logos; the app draws the extension label. The app embeds 32/64/128/256 px PNGs (`crates/xx-ui/assets/kind-icons`, about 14 MB, through `build.rs`) and picks the smallest size at least twice the drawn size. `xx_core::IconStyle` (Line, Flat, Soft3d, System) replaces the views file's `system_icons` flag: it is stored as `<token>\t@icons`, and the old `system\t@system-icons` line still reads as System. View ▸ Icon style and Settings ▸ Appearance ▸ Icons both set it; `XXPLORER_ICONS` takes a token. `xx_desktop::kind_icons::pick` walks the MIME type's icon-name list (`MimeDb::icon_names`) for the first name in the set, with aliases for types whose own name differs, such as `text-x-shellscript`, `application-toml` and `application-x-pie-executable`. It never aliases a common ancestor (`application-zip`, `text-plain`), which would catch docx or every text type. Folders use the home and user-dirs icons from `user-dirs.dirs`, read once at startup; entries without a MIME type yet fall back by `EntryKind`. Thumbnails still replace file icons, and in these styles folders show their set icon without the 2×2 preview. Check: `scripts/e2e/kind-icons.sh`. 2026-12-01: Flat paper is the default style; the views file stores any other style, so an explicit choice of Line is kept. This settles Q3. |
| 2026-11-30 | Owner requests after B17: (1) the default scale is 90 % at Plasma's default 10 pt and grows in proportion from there (`scale::DEFAULT`); the slider still sets any size by hand, and `XXPLORER_SCALE` (a percentage) overrides it for the end-to-end scripts, which pin 100 % to keep their coordinates. (2) The light theme is "metal light" (`theme::metal_light`), built from mkit's shadcn light with Finder-like tokens: white content, a cool grey sidebar (#e3e5e9), grey hairlines and a blue accent, plus three palette tokens. `toolbar` (the header bar and list column header) and `chrome` (the tab strip and active status bar) are top-to-bottom gradients, and `chrome_edge` is the darker line under the toolbar. Every other theme keeps its current look because the tokens default to the fills those bars already had, and the sidebar's top bar joins the toolbar only when the palette's `unified_toolbar` is set. Selections use the accent. System's light side and the Light setting use it; `XXPLORER_THEME=shadcn-light` keeps the old look for tests. (3) Accent colours can be picked: `accent = "#rrggbb"` (`Accent::Custom`), set from eight preset swatches or a colour-code field under the accent select, applied through the same tokens as Plasma's accent (not in high contrast). |
| 2026-11-30 | Polish B17: the status bar's selection summary and low-space rule are pure functions in `shell/mod.rs` (`selection_summary`, `low_space`: under 1 GiB or 5 %), with the free-space part its own coloured span. The zoom slider is an uncontrolled mkit `Slider` per pane, rebuilt when the view mode changes (each view has its own level count, and `Slider` has no range setter) and kept in step with Ctrl+= through `ViewSettings::zoom_level` and `set_zoom_level`. Confirmations use `status_confirm`, a notice with a generation-checked timer, so a later notice is never cleared by an older timer; errors stay sticky. A finished transfer's card offers Undo only while it is the newest cleanly finished card, and the click calls the new `UndoHistory::undo_if_latest(journal)`. That undoes only if the job's journal is still the latest undoable one (compared by file name, as the paths may be spelled differently) and otherwise fails without touching anything, so it can never undo something done after the card appeared. The plain "Undo last operation" (Ctrl+Z) is unchanged. Cards dismiss themselves 8 s after finishing. |
| 2026-11-30 | Polish B16: `xx-core::dates` formats listing dates, relative ("Today, 14:02", "Yesterday, 09:10", then the full date) or absolute (`[view] dates`). The locale's `D_FMT` and `T_FMT` come from glibc through `newlocale` and `nl_langinfo_l` (thread-safe, its own locale object, from `LC_ALL`/`LC_TIME`/`LANG`), and the formatting is jiff's. ICU (icu4x) was the alternative, but it is a large dependency for two patterns. Seconds are dropped and a 12-hour hour is unpadded, as Qt's short format writes them. C/POSIX or an unknown locale keeps the design's format. Relative applies only in listing columns; `format_modified` (inspector, Properties, tooltips, conflicts) is now the locale's absolute form. A timer repaints every window at the next local midnight. Words like "Today" are English until the app gets translations. |
| 2026-11-30 | Polish B15: item tooltips live in `shell/item_tip.rs`. Rows, tiles and current-column rows report hover through `on_hover` to `Shell::item_hovered`, which arms a 700 ms timer guarded by a generation counter. The card is a deferred, anchored overlay at mkit's tooltip layer, placed below-right of where the pointer entered and snapped to the window. It has no handlers, so it never takes the hover from the item beneath. Its extra rows come from `preview::item_details`, now shared with the F11 inspector, loaded off the UI thread for the hovered file only. Suppression is one predicate (`tip_allowed`) checked both when the timer fires and at render, so a drag, menu or rename that starts while it is up removes it; key presses, clicks and scrolling also hide it outright. It doesn't require an active window: the headless test compositor never reports activation to GPUI, and GTK shows tooltips on inactive windows too. `[behaviour] tooltips` (default on) turns it off. |
| 2026-11-30 | Polish B14: single-click mode follows `[KDE] SingleClick` (read by `xx-desktop::kde`, watched with the rest of `kdeglobals`) unless Settings → Behaviour → Open items picks Single or Double click (`[behaviour] click`). All views already route item clicks through `Shell::click_item`, so the mode is one branch there: a click count of 1 opens in single-click mode, 2 in double-click mode, and in single-click mode a second click is ignored outright, as KDE ignores the double-click event, so a habitual double-click can't open what lands under the pointer in the new folder. The selection toggle is `Shell::selectable`, wrapped around the icon in the list, icon and column views. It is a round button at the icon's top-left: a plus shown on hover through a GPUI group (`ITEM_GROUP` on each row or tile), and a check in the accent colour on selected items. Its mouse-down stops propagation, so the row neither opens nor starts a band. mkit's `Select` swallowed Escape with its list closed, so Escape didn't close Settings after a pick; it now propagates (mkit PR #7). |
| 2026-11-30 | Polish B13, scale slider (owner request): Settings → Appearance → Scale is an mkit `Slider` (80–160 %, 5 % steps) with a "Follow Plasma's font size" `Switch` below. `config.toml` stores `scale = "plasma"` or a percentage (hand-written values snap to the step and clamp); this replaces the `text_size` key from earlier the same day, which was never committed. The slider is uncontrolled and the UI rescales on `InteractionEnded`, not on each `ChangeRequested`: rescaling mid-drag would move the slider under the pointer. The label beside it follows the drag. Moving the slider turns following Plasma off; the switch turns it back on. mkit's `Slider::cancel_gesture` consumed Escape with no gesture active, so a focused slider kept the dialog open; it now calls `cx.propagate()` (mkit PR #7, with a test). mkit's `Select` list also let a click on an option through to the control beneath it (found when the Accent colour list hung over the slider); the list now occludes (same PR #7, with a test). The Slider then still took that click, because its pointer-down listener ran in the capture phase and only checked its bounds; it now inserts a hitbox and hit-tests the press (`Hitbox::is_hovered_at`), so occlusion holds (PR #7, with a test). This was the intermittent B13 accent e2e failure. |
| 2026-11-30 | Polish B13 (font scale): one app-wide UI scale, Plasma's general font size / 10 pt in 5 % steps clamped to 80–160 %, applied like page zoom instead of a text multiplier, so rows, paddings and the header grow with the text as in Qt apps. xx-ui's sizes are design units: every module imports `crate::scale::px` (design × scale) in place of GPUI's, and mkit gets the same scale through its typography, spacing and control tokens (radii, borders and shadows stay). GPUI's `rem_size` was the alternative, but nothing used rems and arithmetic sites would need the scale anyway. Arithmetic that meets measured layout converts at the boundary: viewport and view widths, rubber bands, Quick Look's pan, header text widths and column-resize deltas come back to design units with `scale::units`, so stored column widths stay design units. Window geometry, CSD shadows and resize edges stay in compositor pixels (`gpui::px`). The scale is a process-wide atomic read at render time; a change re-resolves the theme and refreshes every window. |
| 2026-11-30 | Polish B13 (accent, live light/dark): the light/dark preference already reaches us through GPUI, which follows the desktop portal's `color-scheme` and notifies each window; B27's global re-resolve applies it to all windows. The accent is read from `kdeglobals` by `xx-desktop::kde` (KConfig cascade: `$XDG_CONFIG_DIRS` defaults under the user's file, key by key): `AccentColor`, else the scheme's selection background, as Plasma does. It maps onto mkit's `accent` and `focus` tokens plus two palette fields, `selection` (the bar on selected and active rows, the text colour by default) and `selection_ring` (selected icon tiles, the border by default), so the design's neutral look is unchanged when there is no accent or the setting is Theme. Text on the accent is black or white by WCAG contrast rather than Plasma's selection foreground; high contrast ignores the accent. Font scale followed in the same change (below). |
| 2026-11-30 | xx-ops journal locks settle before counting as held. A `flock` belongs to the open file, and a child forked by any thread holds copies of all descriptors until its `exec`, so a journal this process had just let go of could look locked. Recovery then missed the job, Retry failed with EAGAIN, and Undo could skip the latest operation and pick an older one. The xxplorer process forks constantly (the thumbnailer helper, launched apps, terminals). `xx-ops::lock` retries a held lock for up to 500 ms before answering "running elsewhere". Journals this process holds are registered by device and inode, so one of its own running jobs is answered at once. Copy, attribute and archive journals and the Undo lock all go through it. POSIX record locks, which a child doesn't inherit, were rejected: any open and close of the file by the process (a preview of the jobs folder, say) would drop them. This was the flaky `enospc_leaves_only_a_private_stage_and_retry_publishes` (15 of 320 runs under load, 0 of 720 after the fix); `a_journal_let_go_while_a_child_is_forking_is_still_found` opens the window on purpose. |
| 2026-11-30 | Polish B27: settings live in `~/.config/xxplorer/config.toml`, read and written by `xx-core::config` with `toml_edit` (already in the lockfile), which changes only the keys the pane sets and keeps comments, layout and unknown keys. A file that doesn't parse is never overwritten; the settings in effect stay and the pane shows the error (line and column). The UI holds one app-wide `Settings` global that the theme reads, plus a watch on the config folder for hand edits. Windows report the system light/dark appearance into a global, so a theme change re-resolves once for every window. `XXPLORER_THEME` overrides the file (tests use it) until a theme is picked in the pane. The pane is a dialog with mkit `Tabs` (vertical, one per section), `FormLayout` and `Select`; each future section is one tab and one render function. mkit's `FormLayout` gets a fixed `.id()`, as its default id changes every frame and drops clicks on the controls inside (to fix upstream). Ctrl+Shift+, is also bound as `ctrl-<`, which is how the key arrives with Shift held. |
| 2026-11-30 | Polish B12: Places state is one app-wide global (`xx-ui/src/places.rs`) instead of a copy per pane, reloaded after each write and whenever `user-places.xbel` changes (a watch on its folder, as writers replace the file by rename). Writers in `xx-desktop::places` edit the file's text in place, element by element, and only add or change the keys Dolphin uses (`IsHidden`, `GroupState-<group>-IsHidden`, a `<separator>` with a `UDI` for devices), so everything else Dolphin and KDE dialogs store survives. Unhiding writes `false` rather than deleting the key, as KIO does. The Devices section stands for two of Dolphin's groups (Devices and RemovableDevices) and hides both. Show All Entries is per session and app-wide, not saved, and turns itself off once nothing is hidden. The context-menu backdrop now covers the whole window: before, it covered only the pane, so a menu over the workspace's sidebar let clicks through to the rows beneath. Dialogs with more than one field show a caption above each field. |
| 2026-11-30 | Polish B10: entries carry `hidden` (a dotfile, or named in the folder's `.hidden`; set by the listing and by watcher updates) and `mount_point` (a folder whose `st_dev` differs from its parent's, found with one stat of the folder per listing). Readability is worked out at draw time from the mode bits against `Identity::current()` (effective uid plus all groups; root reads everything; folders need r+x; an unknown mode is never marked locked). `views.rs` wraps both icon paths (`small_icon`, `big_glyph`): hidden items get half opacity, and badges go in the corners, lock first and then link or drive. `design/` has no emblem art, so the badges use the app's lucide icons on a background-and-border disc (mkit tokens). `Update::Entry` now boxes its entry, because the two new fields took `Entry` past clippy's enum-size limit. |
| 2026-11-30 | Polish B9: spring-loading uses GPUI's `on_drag_move::<T>` for both our own `DragFiles` and other apps' `ExternalPaths`, because Wayland drags in arrive as an `ExternalPaths` drag. Each folder row (list, icons, columns), each Places entry and each tab reports the pointer entering or leaving it. `xx_ui::spring::Spring` arms a 700 ms timer on entry, and fires only if the pointer is still on that element. Targets are keyed by path and bounds, because the same folder can be both a Places entry and a listing row. The pane's own background is not a spring target. The first spring in a drag records where the pane (current folder and history depth) or the workspace (selected tab) started, then watches `has_active_drag`. Drop handlers mark the drag as dropped: then everything stays where it sprang to. Otherwise (released where nothing accepts files, or a Wayland drag that left), the pane reloads its starting folder with the history truncated, and the workspace reselects its tab. |
| 2026-11-30 | Polish B8: Trash gains two list columns, Original location and Deletion time (`Column::OriginalLocation`/`Deleted`, tokens `origin`/`deleted`). They come from each item's `.trashinfo` via `Entry::trash` (`xx_core::entry::TrashInfo`, boxed so other entries pay one pointer). DeletionDate is parsed as local time per the spec. Both columns sort, and Deletion time starts newest first. They appear only in Trash: the Columns menu offers them there alone, and other folders drop them, and a Deletion-time sort, from the last-used settings they're seeded with. Until Trash has settings of its own (`ViewStore::has_own`), it opens with Original location, Deletion time, Size and Kind, newest first. A bar above the list (mkit Buttons) shows the count, Restore for the selection, and Empty Trash…, which keeps its confirmation, where Enter does not confirm. |
| 2026-11-30 | Polish B7: a folder that can't be shown as asked gets mkit's `InlineAlert` above the view, with one action. The wording, severity and action come from `xx_core::problem`, which is headless and tested. Errno sorts the cases: EACCES is "permission denied" with Go up; ENOENT is "doesn't exist" with Go up to the nearest existing folder; ENOTCONN, ETIMEDOUT, EIO and similar errors on a network volume are "connection lost" with Reconnect; anything else is shown with Retry. The pane remembers which volume holds the folder. A folder deleted while open shows its nearest parent with a dismissible note. When the volume leaves the mount table, the pane shows "isn't mounted" (Mount while udisks2 still lists the drive, else Go up) or "connection lost" (Reconnect). Reconnect drops a dead SFTP mount, or re-mounts a gvfs share through Connect to Server (`xx_sys::mounts::gvfs_address`), and returns to the same subfolder. Mount goes through udisks2 and does the same. Shares Connect to Server doesn't know, such as fstab NFS/CIFS, fall back to Retry. A FUSE share whose connection dies but stays mounted is noticed on the next load or F5, not proactively. After an action or a dismissal, keyboard focus returns to the listing. |
| 2026-11-30 | Polish B6: the header fits any width down to the 640 px minimum instead of clipping from the right. `shell/header_fit.rs` (pure, unit-tested) works from the header width (the window minus the 220 px sidebar) and the measured crumb widths. It folds leading path segments into a "…" menu (nearest parent first), keeping the current folder, which truncates as a last resort. When even "… › current folder" doesn't fit, it narrows the search field to 160 px, then turns it into a button, whose field opens in the breadcrumb's place while focused or holding a query, then drops the view switcher (More ▸ View keeps its modes). At least 48 px of empty breadcrumb always remains for dragging the window. Its fixed widths mirror `render_header`'s; change both together. mkit's `SearchField::focus_handle` panics until the field has rendered once, so the collapsed field stays mounted at 0 px and Ctrl+F waits a frame just after navigating, which replaces the field. That is an mkit bug to fix upstream. |
| 2026-11-30 | Polish B5: file operations that run past 1 s register with Plasma's tray through `org.kde.JobViewServerV2` (only when the name already has an owner; never bus-activated), and the tray's suspend, resume and cancel drive the same `JobControl` as the panel's buttons. The client is headless in `xx_sys::jobview`: one thread per job, progress coalesced to at most one `update` per 200 ms, calls addressed to the server's unique name, and one signal router per connection, which accepts requests only from the view's owner. A job the tray shows gets its result there, so no second notification; a job it didn't show (too short, no tray, or plasmashell restarted mid-job) raises an `org.freedesktop.Notifications` notification if it finished while no xxplorer window had keyboard focus. Cancelled jobs never notify. Ejecting or unmounting a removable drive always raises a "can be removed safely" notification. The JobViewV3 keys were read from the installed `libnotificationmanager`, and checked against a fake plasmashell (`crates/xx-sys/tests/support/fake_plasma.rs`), not yet against the real tray. |
| 2026-11-30 | Polish B4: F2 on one item edits its name in place (list, icons and columns), preselecting the name without its extension (`xx_core::rename`, compound `.tar.*` suffixes kept together, dotfiles and folders whole). Enter, Tab/Shift+Tab and losing focus commit; Escape cancels; a name with "/" is refused and editing continues. Names that aren't plain text keep the escaped dialog, as do batch renames. The editor sits inside the listing, so an `InlineRename` key context masks the listing's bindings with `NoAction`, and type-ahead ignores keys while editing. A clean rename no longer leaves a "Moved 1 item" card (new `CardOperation::Rename`); conflicts and errors keep one, labelled "Renamed". This needed mkit's TextField to handle Backspace, Delete and Home/End on Linux (it handled none) and to expose `select_utf16`: branch `text-field-editing-keys`, stacked on #3 like the others, and on the local `xxplorer-local` branch. Unlike B1–B3, B4 does not compile against the pinned rev until that lands. |
| 2026-11-30 | Polish B1–B3 and two mkit fixes. The window title is "‹folder› — xxplorer" for the focused pane; thumb buttons go back/forward over the pane under the pointer, and over the shared toolbar/sidebar for the focused pane; icon-only controls get mkit tooltips with their shortcuts. mkit `Tooltip` re-keyed its element on every render, so tooltips never appeared (branch `tooltip-stable-id`), and `ContextMenu` closed a clicked submenu on the next pointer move over its own row, so every submenu flashed shut (branch `context-menu-keep-open-submenu`). Both are fixed upstream-first and stacked on mkit #3; xxplorer builds them through the local `[patch]` (§2.1) on the vendored `xxplorer-local` branch until they merge and `MKIT_REV` is bumped. The committed xxplorer code builds unchanged against the pinned rev. |
| 2026-11-30 | M2: When the sidebar is hidden, the toolbar starts with a Show sidebar button (the same sidebar icon, before Back/Forward). The design only has Hide sidebar inside the sidebar, which disappears with it, leaving F9 as the only, undiscoverable, way back. |
| 2026-11-23 | M6: SFTP writes go through the same job engine as local files rather than a separate remote transfer path. The FUSE layer supplies what the engine relies on: session-stable inode numbers that follow renames, no-replace publish via SFTP rename, `posix-rename` for replace, EINVAL for exchange, `fsync@openssh.com`, and no `setstat` through symlinks. Copies onto filesystems without xattr support drop xattrs instead of failing; other xattr errors still fail. Symlink creation is refused on servers that aren't OpenSSH or Dropbear, because the `SSH_FXP_SYMLINK` argument order differs between the draft and OpenSSH. |
| 2026-12-02 | Share backlog (owner request): `docs/share-backlog.md` lists N0–N19 to make NFS and SMB first-class Connect to Server mounts at parity with Finder's ⌘K: every address form, a share picker, favourite and recent servers, a sign-in sheet that can remember passwords in the Secret Service, Disconnect, reconnect after sleep, `smb://`/`nfs://` link handling, then Kerberos, a network browser and mount at login. Ground rules: no root by default (kernel mounts only through M8's polkit helper), secrets never on argv or in the environment, and no backend takes writes until the job engine's safety contract passes on it (N5). Reason for N5 at P1: the publish step is `renameat2(RENAME_NOREPLACE)` with no fallback, untested on GVfs, CIFS and NFS. N0 (backend spike on the loopback servers and `mars`, plus `design/ConnectToServer.dc.html`) comes first. |
| 2026-12-02 | Share backlog N0 (GVfs half; `spikes/shares/RESULTS.md`): the share probe (`crates/xx-ops/examples/share-probe.rs`) ran through GVfs against a loopback Samba and the owner's ZFS NFS export (`tank/temp`, owner-approved scratch folder, removed). GVfs SMB stays the SMB default: it needs no root, passes `RENAME_NOREPLACE` and times out within about 20 s. GVfs NFS isn't used for writes: in-place opens hang the mount, calls to a stopped server sleep uninterruptibly with no timeout, `fsync` does nothing, and it is NFSv3 only. The owner's `kernel.sh` run (kernel NFS 4.2 on the same export, kernel CIFS on loopback Samba) settled it: NFS mounts through the kernel client via a mount-only polkit helper moved forward from M8 (N16's allow-list), and GVfs NFS mounts read-only until that helper exists. SMB stays on GVfs until the helper exists, then moves to kernel CIFS with `mfsymlinks`. Kernel NFS refuses `RENAME_NOREPLACE` onto a new name (EINVAL), so N5 publishes files by `link` then `unlink` and folders by `mkdir`-claim then `rename` there. The job engine can't copy onto any of the four yet (chmod ENOTSUP on GVfs SMB, symlink errors on GVfs NFS and kernel CIFS, publish EINVAL on kernel NFS, staging left behind), so N5 now covers mode-less and link-less destinations, Windows name rules, one-second mtimes and a no-op `fsync`. |
| 2026-12-02 | Share backlog N5 (engine): `Dir::rename` never replaces, on any filesystem. Where `RENAME_NOREPLACE` gives EINVAL (kernel NFS), a file publishes as a hard link then an unlink. Where hard links are missing too, or for a folder, the name is first claimed with an exclusively created empty file or folder, then a plain rename replaces that claim. Copy publishing journals the claim (`Record::Claim`), so a resumed job renames over its own claim; skipping or keeping both removes it. Overwrite without `RENAME_EXCHANGE` moves the old item into the stage (`replaced`) and then publishes as new; a resumed job carries on from there. chmod ENOTSUP, or a chmod that changes nothing (kernel CIFS; the mode is read back), is "permissions not kept" (shown on the job card), and staging clean-up no longer needs chmod. A destination on a GVfs FUSE mount (`/proc/self/mountinfo`), where `fsync` does nothing, is journaled as `cached_writes`, and its card says "the share can't confirm it's on disk". A destination without symlinks fails just that item ("Links can't be created on this destination"). Names a share refuses get a message naming them. Tests: `crates/xx-ops/src/share_tests.rs` injects each share quirk and crash point through `crate::quirks`, which compiles to `false` outside tests. On real shares (with the owner's `kernel.sh` rerun): a tree copies on GVfs SMB, GVfs NFS, kernel CIFS and kernel NFS 4.2. On kernel NFS a symlink publishes by hard link and a folder by claim, with no stage left behind. Links stay impossible on both, and GVfs NFS symlinks are invisible (`lstat` ENOENT, `readlink` ENOSYS), which supports keeping GVfs NFS read-only. |
| 2026-12-02 | Share backlog N1: `xx_sys::network::Server::parse_typed` takes Finder's SMB address forms: `smb://server[/share[/folder]]`, `cifs://`, `user@` and `DOMAIN;user@`, ports, IPv6 hosts, Windows `\\server\share` paths (names encoded as typed), and bare names or IPs, which mean SMB. A password in the address is lifted into `Typed::password`. It signs in once (user and domain fall back to what GIO proposes), and `Server` never holds it, so bookmarks, labels and messages can't show it. `server.user()`, `domain()` and `share()` (bytes) fill the sign-in sheet when GIO proposes nothing. `nfs://` gets its own "not supported yet" message until N6. An address without a share is refused at connect time until the N2 share picker exists. Loopback Samba: a domain-qualified pasted password and a bare `host:port/share` both mount. |
| 2026-12-02 | Share backlog N2 (SMB): Connect to Server on `smb://server` lists the shares through GVfs's SMB browser (`list_smb_shares`, sharing `mount_smb`'s sign-in, so guest and password servers both work) and shows the picker. The picker is its own view inside the dialog, so "Show hidden shares" can re-render it. A picked share's address is built from the typed one (`Server::with_share`), keeping user, domain and port, because GVfs's target URIs drop the port. The browse mount is unmounted after listing when the listing made it, so it doesn't appear under Network. The chosen shares mount one after another with the same in-memory credentials; the first opens. "Save in Network" saves the server address, which reopens the picker. The NFS export list moves to N6. |
| 2026-12-02 | Header search in a folder with a long name: the "Search ‹folder›" placeholder widened mkit's SearchField past its fixed width, over the ⋯ menu and the window buttons. Fixed in mkit, on the local `xxplorer-local` branch through the uncommitted `.cargo/config.toml` patch (§2.1), upstream as [s4njee/mkit#9](https://github.com/s4njee/mkit/pull/9). SearchField's input slot gets `min_w_0`. TextField clips its row and ends a placeholder that doesn't fit in an ellipsis. A new draft builder, `TextField::with_trailing_inset` (forwarded by `SearchField::trailing_inset`, pending maintainer API approval), keeps text clear of xxplorer's "Ctrl+F" hint (`SEARCH_HINT_INSET`). Specs updated. Check: `scripts/e2e/search-long-name.sh`, which fails without the fix. mkit's registry screenshot baselines weren't re-run, since short placeholders render as before. |
| 2026-12-02 | M7 search: a new headless crate `xx-search` (plan §4.1 listed search under `xx-vfs`, which doesn't exist; a crate of its own keeps `ignore` and the grep crates out of `xx-core`). The query language follows Explorer's `key:value` style with Finder-like words, and all terms must hold. Search results reuse the listing instead of a `search:` VFS. The pane keeps its folder as the location, the view switches in memory to a list with Path (never saved to the folder's view settings), and `Locations` reports `search:FOLDER?QUERY`. Network and FUSE mounts below the root are skipped (share N0: a dead server would hang the walk). Hits are sent every 64 or every 100 ms, so rare matches show at once. Enter in the field now searches; Down still moves to the list, as does Enter in an empty field. Tag reading and writing (`user.xdg.tags`) went into `xx_core::tags` for both search and the coming tag UI. |
| 2026-12-02 | M7 tags: the reverse index plan §6.9 gives to `xx-index`/`state.sqlite` is for now a small TOML store per user (`tags.toml`: name, colour slot, known paths). It fills from xxplorer's own tag writes and from every completed `tag:` search. A tag's view is the search engine seeded with the known paths (checked against the attribute first), so it is instant for files xxplorer tagged and complete after a walk of home. No background crawl yet. Tag colours are a fixed eight-colour data palette (like Disk Usage's classes), not theme tokens. Tag edits aren't undoable (they're not file operations). |
| 2026-12-02 | M7 Recent: read-only from `recently-used.xbel` and `kactivitymanagerd/resources/database` (`ResourceScoreCache`, opened `SQLITE_OPEN_READ_ONLY`, so the running activity manager is never disturbed). xxplorer writes no recents of its own yet; the apps that open files record them. Recent views reuse the search view (a list from many folders, kept out of the folder's view settings). The last-use time is shown in the Accessed column rather than a new column. Navigating to the folder a search or Recent view sits in now ends the view. |
| 2026-12-02 | M7 command palette: Ctrl+K and Ctrl+Shift+P (VS Code's and Explorer-era habits; neither was bound). Actions come from the shortcuts sheet's label table, so the palette and the sheet can't disagree, and are dispatched with the pane focused, so they behave exactly like their keys. Folder frecency is a small text file rather than `state.sqlite` (plan §4.5), like the other M7 stores; it can move into a shared state database when one exists. |
| 2026-12-02 | M7 keymaps: a third preset, Windows Explorer, beside the planned Dolphin and Finder (research.md Part 1). Overrides replace every key of an action, in every context its built-in keys had; an action with no built-in key can't be bound yet (nothing says which context it belongs to). Finder's Ctrl+K is Connect to Server, so under Finder the palette keeps Ctrl+Shift+P only. The editor records one key per change; several keys for one action are possible by editing keymap.toml. |
| 2026-12-02 | M7 first-week settings: `external_open` defaults to `reuse` and `tab_bar` to `when-needed`, not the backlog's `tab` and `always`. Those are what the app already did, and the backlog's "today" notes were out of date. A program on a removable drive or network mount always asks before running, whatever `run_executables` says. A program is an ELF binary or a `#!` script with an executable bit; other files with the bit open in their app. Extensions hide only in the drawn name; rename, type-ahead, the filter and screen readers keep the whole name. A startup folder that's gone opens Home with an info bar (a new `problem::Kind::StartupGone`), not a separate notice. The sorting rules aren't view properties and are never written to the views file; folders first from settings applies only to folders without their own sort. S26's `kind_badge` is left for S28. |
| 2026-12-03 | Blackbird theme (the owner's request, outside M7): a sixth theme, `theme = "blackbird"`, from the Blackbird design system's `tokens.json` (dark, dense, one amber accent; mockup on the claude.ai canvas "xxplorer in Blackbird"). It is built in `xx_ui::theme::blackbird()` on mkit's token types, as metal light is, so mkit isn't forked. Besides colours, it switches on the palette's `dense` look: 26/32/40px list rows, striped rows, uppercase 11px column headers, square tabs with an amber line along the active one's top, and the sidebar's grey for the tab strip and status bars. Selections get an amber tint (a new `Palette::selected`, `muted` elsewhere). Its font is IBM Plex Sans (OFL, bundled: three static weights from IBM's repo). Plasma's accent doesn't replace the amber; an accent picked in Settings does. The other themes don't change. Check: `scripts/e2e/theme-blackbird.sh` and the theme tests (contrast of every text colour on every surface). |
| 2026-12-09 | BLACKBIRD (the owner's request): the themes move to the suite's kit, `crates/gui/blackbird`, shared with xxtract. Five themes plus System: Blackbird, a new Blackbird light, Dark (shadcn dark), Light (Metal Light) and High contrast. Dark with light files, plain mkit dark and light and shadcn light are dropped; saved `dark-chrome` reads as Dark, and `XXPLORER_THEME` still takes `shadcn-dark`, `shadcn-light` and `metal-light`. Metal Light's blue (#2563c4), muted text (#5a5a5f) and warning are a step darker, to keep 4.5:1 on the grey bars. Plasma's accent still leaves both Blackbirds' amber alone. |
| 2026-12-03 | My Computer, a start page (the owner's request; research.md Part 1 "Home page" with "Pin files"). Named "My Computer" at the top of Places, so `~` keeps the name Home. Sections: pinned folders (the user's places), drives (as Windows' This PC: usage, eject, connect), frequent folders (the M7 frecency ranking), pinned files, and recent files with "Open file location". Pinned files are xxplorer's own list in `$XDG_DATA_HOME/xxplorer/pinned.toml`, like saved searches, not a tag: Dolphin doesn't see them, and they survive filesystems without xattrs. Mockup first ("My Computer · start page" on the "xxplorer in Blackbird" canvas), copied into `design/MyComputer.dc.html`, then code. Built the same day (`xx_core::pinned`, `xx_ui::shell::computer`): the page covers a pane that sits at `~` underneath, as the Recent views do, so Back, search and the header behave as there; `Locations` reads `computer:`. Drives are the volumes the sidebar shows (hiding one there hides it here; a machine with many ZFS datasets otherwise fills the page), plus saved servers with Connect. Right-click a heading to hide or show sections (kept in `pinned.toml`). Item menu: Pin to / Unpin from My Computer on a single file. Safety: while the page shows, `~`'s hidden listing takes no keys and reports no selection, so Ctrl+A, Delete trashes nothing. Not yet: Back from a folder opened on the page returns to `~`, not the page; no keyboard navigation between the page's items; frequent folders show no last-visit time. Check: `scripts/e2e/my-computer.sh` (seven steps). |
| 2026-12-03 | Gallery (the owner's request; research.md Part 1 "Gallery"): a sidebar location after My Computer showing every photo and video in the Gallery folders as one timeline by date taken, newest first, grouped by month, with a year scrubber and All / Photos / Videos. Folders: `~/Pictures` plus any the user adds from the Gallery's header (kept in xxplorer's settings). Albums: every subfolder of a Gallery folder is an album; opening one narrows the timeline to it and its subfolders ("Gallery › Trip to Tofino"), so albums carved out of a photo library work. Photo-library bundles (`.photoslibrary`, Lightroom catalogs) are walked for originals, but their preview and cache folders are skipped so no photo shows twice. Date taken comes from EXIF (DateTimeOriginal), else the file's time; videos use the file's time until video metadata exists. An index cached by (path, size, mtime) keeps a 171 GB Pictures from being re-read on every visit. Mockup first ("Gallery · photos and videos by date taken" on the canvas, now `design/Gallery.dc.html`), then code. Built the same day: `xx-gallery` (headless: walk, skip rules, EXIF via `kamadak-exif`, a binary cache in `$XDG_CACHE_HOME/xxplorer/gallery.idx`, albums, months) and `xx_ui::gallery` (one shared index; every open rescans, which the cache makes cheap) with `xx_ui::shell::gallery` (the view, drawn with `gpui::list` so only rows on screen are built). On the owner's `~/Pictures`: 6,764 of 28,681 files kept (5,407 dated by EXIF, 647 videos), 33 s for the first scan, 15 ms after. Folders: `[gallery] folders` in config.toml, edited by "+ Add folder…", a folder's "Add to Gallery" and a chip's "Remove from the Gallery". Like My Computer, the page covers `~` underneath and takes no list keys. Not yet: video length (the badge just says video), keyboard navigation and Quick Look between tiles, a live view while the Gallery is open (it rescans on each visit). Check: `scripts/e2e/gallery.sh` (six steps, a real thumbnail among them). |
| 2026-12-03 | Disk Imager plan (the owner's request): `plan-imager.md` plans writing Linux ISOs and disk images (raw, xz, gz, zst, bz2, single-image zip) to USB drives, as a Flash view inside xxplorer ("Flash to ▸" on image files, "Flash image…" and drops on My Computer's USB drive cards and the sidebar's devices) and as a standalone app `xximg`, like Disk Usage and `xxdu`. Safety rules: only whole-disk removable drives that hold no system mount and aren't the image's own drive are ever listed; identity (drive, serial, WWN, size) is rechecked before opening; one unskippable confirmation names every partition that will be lost; verify reads the stick back. Privileges come from udisks2 `Block.OpenDevice` (fd over D-Bus, `O_EXCL`), which polkit grants here as `auth_admin_keep` (one password prompt from Plasma's agent): no root helper, no shell. Windows ISOs are refused in v1 rather than written in a way that won't boot. Milestones I0–I5; nothing built yet. |
| 2026-12-03 | Disk Imager I0 done (`spikes/imager/RESULTS.md`, on a Kingston DataTraveler 3.0 the owner gave up for it). udisks2 `Block.OpenDevice("rw", {flags: O_EXCL|O_DIRECT})` works through zbus, with one polkit prompt per process (later opens 0.02 s) and `st_rdev` matching the block's `DeviceNumber`. All four write methods verified byte for byte and wrote at the stick's speed (~10.5 MiB/s sustained after a 30–60 MiB/s burst; reads ~100 MiB/s). Default: `O_DIRECT` with 16 MiB buffers (fastest by ~5 %, honest progress by construction), falling back to buffered + `fdatasync` every 64 MiB. Time left uses the last 20 s, because the stick's cache makes the start 4–6× faster. Current milestone there: I1. |
| 2026-12-03 | Commands in the address bar (the owner's request; research.md Part 1). `xx_desktop::address`, headless and tested. Command words run a program in the current folder with no shell and no arguments: `term` (also `terminal`, and Explorer's `cmd` and `wt`) opens the user's terminal; `code` opens the folder in VS Code (else `code-oss`, `codium`, `vscodium`); `git gui` runs there. A file or folder of the same name wins, so existing navigation never changes; a missing program says so in the status bar. `xdg:NAME[/more]` names well-known folders anywhere a typed path is expanded (location bar, Add Gallery folder, extract destination): the user dirs from `user-dirs.dirs` (`xdg:downloads`; a disabled one is home, as `xdg-user-dir` answers), the base dirs (`xdg:config`, `data`, `cache`, `state`, `runtime`), and `applications`, `autostart`, `trash`. Tab completes the names. The command list is fixed for now; user-defined commands would belong with research.md Part 2 item 22. |
| 2026-12-03 | Disk Imager I1 done (`plan-imager.md` §13): the headless `xx-image` crate detects formats, sizes and kinds (hybrid ISO, plain ISO, Windows installer by its tree or label, disk image), finds sidecar SHA-256 sums (GNU, BSD/Fedora, bare), sorts drives into targets and refusals with the identity recheck, and writes through a bounded pool of aligned 16 MiB buffers with per-block CRCs and a SHA-256, then verifies by reading back; 25 tests cover every refusal and fault (EIO, ENODEV, full drive, short writes, cancel, a damaged image, a corrupt read-back). xz decodes multi-threaded (202 MiB/s vs 39). A new process gets a new polkit prompt. Current milestone there: I2. |
| 2026-12-03 | Media and document columns (the owner's request; research.md Part 1). Ten optional list columns under Columns ▸ Media and documents: Dimensions, Date taken, Camera, Length, Bit rate, Artist, Album, Title, Pages, Authors, each sortable (items with a value first in both directions; Dimensions by pixel count). Values come from the new headless `xx-meta`: `imagesize` headers plus EXIF (`kamadak-exif`, dates via `xx_gallery::parse_exif_time`, rotation applied except for HEIF/AVIF, whose `irot` already did); `lofty` for audio (cover art skipped); `ffprobe` for video, as no Rust crate reads every container; PDFs through `lopdf`'s metadata loader up to 32 MB and Poppler's `pdfinfo` above (lopdf reads the whole file into memory: a 567 MB scanned book would cost that per reader); ODF `meta.xml` and OOXML `docProps` through `zip` and `quick-xml`. Helper programs run with a 10 s deadline and are optional. Files are read only while a media column is shown or sorted on, on 4 threads, shown items first, results every 100 ms; `xx_meta::Cache` keeps them in memory by (device, inode, mtime, size), so a changed file is read again and every pane shares the results. Not persisted across restarts yet; nothing groups by these columns, as xxplorer has no grouping. Checks: `xx-meta` unit tests (fixture PNG, WAV, PDF, ODT, DOCX, EXIF), a sort test in `xx-core`, a GPUI test, and `scripts/e2e/media-columns.sh`. |
| 2026-12-03 | Properties in tabs with parallel totals (the owner's request). The dialog has General (kind, location, size, dates, Open with), Permissions (owner, group, mode, recursive apply, ownership) and, for regular files, Checksums tabs (mkit `tabs`). Folder size moved from `xx_core::info::dir_size` (one thread, kept as the tests' and benchmark's reference) to `xx_du::total`: the disk-usage scanner's walk (`openat`/`getdents64`/`statx DONT_SYNC`, `min(32, 2 × CPUs)` detached workers, cancel inside a folder) keeping only running totals, so no memory per item. Measured on the owner's machine, release build, warm: `~/Projects` 1.26 M items 17.9 s → 2.0–3.7 s, `/usr` 6.0 s → 1.2 s, `~/.cache` 5.7 s → 0.57 s, same totals (`cargo run --release -p xx-du --example total -- DIR`). "Same filesystem" is now the scanner's: a ZFS pool or btrfs filesystem counts as one, so a folder holding several datasets (`/mnt/raid6`) is counted whole instead of stopping at each dataset; other filesystems inside are skipped and reported ("1 folder on other drives not counted"). Several selected items open one summary (what's selected, their folder, one combined total; no tabs) instead of the first item's Properties. Each finished total is kept in memory for the session and shown at once the next time ("as of 3 min ago, counting again…") until the new count passes it. Checks: `xx-du/tests/total.rs` (matches the reference walk; hard links; selections; faults: unreadable, swapped, vanished, other filesystems, cancel on a hung mount), GPUI tests, and `scripts/e2e/properties-tabs.sh`; `scripts/e2e/m6-properties.sh` updated to click the tabs. |
| 2026-12-03 | Folders tree (F7; plan §5, pulled forward from M8 at the owner's request). Nemo's way, chosen by the owner over a Dolphin-style separate panel and over a section in the sidebar: F7 (or the tree button in the sidebar's top bar, or the sidebar's background menu) switches the whole sidebar between Places and Folders for every window, and the choice is kept in `~/.local/state/xxplorer/sidebar`. F7 with the sidebar hidden brings it back showing the tree. The tree has two roots: Home (open at start) and Root (`/`). It opens the folders on the way to the current folder, highlights that row and scrolls it into view; the current folder itself stays closed, since the view beside the tree shows its contents. The model is `xx_core::folder_tree`, headless and tested: expanded set, cached subfolder listings, flattened rows, and "Loading…" under a folder still being listed. The UI lists folders off the UI thread, then probes each subfolder for a subfolder of its own to decide its chevron, except on network mounts (NFS, SMB, FUSE), where chevrons stay until a folder is opened; a probe gives up after 5,000 entries and assumes a subfolder. Hidden folders follow S1 per folder, as column view does: each folder's own Ctrl+H choice, `.hidden`, the patterns and `hidden_folders`. The folder on the way to the current one is always listed, dimmed if it is hidden. Rows are a `uniform_list` (28 px, 14 px indent per level). Clicking a row opens the folder; Ctrl+click or a middle click opens it in a new tab; the chevron only expands or collapses, and expanding lists the folder again. Rows take drops and spring open as Places rows do. The context menu has Open in New Tab, Add to Places, Properties and Show Places. Watch events that add, rename or remove folders in the current folder relist it. Rows are drawn in xx-ui instead of with mkit `tree`, which is a bordered card with 32 px text-only rows and no icons, drops or virtualisation. The tree button's icon is Lucide `folder-tree`, which the design doesn't have. Keys (the WAI-ARIA tree pattern mkit `tree` follows, in a `FolderTree` key context): F7 into the tree, a click or Tab gives it focus, outlined on the cursor's row. Up and Down move a cursor, and the view opens the cursor's folder once the cursor has rested for 200 ms, as Explorer's navigation pane does, so holding a key doesn't load every folder on the way. Right opens a folder or steps into it; Left closes it or steps out to its parent. Home, End, Page Up and Page Down jump. Enter or Space opens the cursor's folder at once, Ctrl+Enter opens it in a new tab, and Escape opens it and returns to the file list. F7 back to Places returns the keyboard to the files. The moves are `xx_core::folder_tree::key_move`, tested headless. Checked by `scripts/e2e/folders-tree.sh` (headless labwc) and unit and GPUI tests. |
| 2026-12-03 | Format (research.md Part 1, the owner's request, with FAT32, XFS and ZFS on Linux and APFS on macOS). `xx_sys::format`, headless rules plus runners. Filesystems: on Linux exFAT, FAT32, NTFS, ext4, Btrfs and XFS through udisks2 (`Block.Format`, and `PartitionTable.CreatePartitionAndFormat` for a whole drive). FAT32 is `vfat` with `mkfs-args -F 32`. ZFS is a one-disk pool through one `pkexec /bin/sh -c` script with every value passed as a positional argument: `zpool create -f -o ashift=12 -o cachefile=none -O compression=lz4 -O xattr=sa -O acltype=posixacl -m /run/media/$USER/NAME` (`cachefile=none` was added with the USB-pool row below, so a stick's pool isn't imported at boot), using the drive's `/dev/disk/by-id` name, then the mount is handed to the user. On macOS APFS, exFAT and FAT32 go through `diskutil eraseDisk/eraseVolume`; those arguments are built and tested but have never run on a Mac (`docs/port-macos.md` §5). Unavailable filesystems are listed with what they need (udisks2 `CanFormat`; `zpool` and `pkexec`). Labels are checked per filesystem (FAT32 upper case and 11 characters, exFAT 15, ext4 16 bytes, XFS 12, ZFS pool-name rules), and so are minimum sizes (XFS 300 MiB, Btrfs 115 MiB) and FAT32's 2 TiB maximum. A whole drive gets MBR for FAT32, exFAT and NTFS below 2 TiB and GPT otherwise, with the matching partition type. Options: quick or full (udisks2 `erase=zero`; ZFS is always quick), LUKS2 (udisks2 filesystems only), and the clicked volume or the whole drive. Safety follows the imager (plan-imager.md §4): removable drives only (USB, SD, removable media; loop devices only in `XXPLORER_FORMAT_ALLOW_LOOP`), never a drive with a system mount (`/`, `/boot`, `/home`, …), active swap, an LVM, RAID or bcache member, or a member of an imported ZFS pool (read from `zpool list -v -H -P`; the error says to export it). A stick holding an exported pool may be reformatted. An unlocked LUKS volume's device-mapper device is judged by its drive, because udisks2 flags every dm device as system; `xx-image/src/targets.rs` has the same rule and probably the same bug, so it refuses a stick with an open LUKS volume. The identity (drive, serial, WWN, size, volume) is checked again in a fresh snapshot right before erasing, and Format stays disabled until the device's name (`sdr1`) is typed. udisks2 calls pass `auth.no_user_interaction` and don't use `tear-down`: tear-down asked for the admin password (`modify-system-configuration`) on a stick with no fstab or crypttab entries. Busy unmounts are retried for 5 s, because KDE reads a filesystem for a moment right after it is mounted. UI: the dialog lists every drive that may be formatted, as the whole drive and as each of its volumes. It opens with the clicked volume preselected from a removable drive's sidebar menu ("Format…"), or from My Computer's menu ("Format a Drive…"; blank and ZFS sticks have no sidebar entry). The format runs off the UI thread, and the result comes back as a status notice with the mount point. Verified on real hardware: the 16 `tank` disks, both NVMe drives and zram are refused. The Kingston DataTraveler (29 GB) took whole-drive FAT32, exFAT in place, ext4 in LUKS2, whole-drive XFS over the open LUKS volume (unmount, lock, new GPT), Btrfs in place, and a ZFS pool; the admin password was given in polkit's dialog. The Generic macOS installer stick (63 GB, EFI and HFS+) went to a whole-drive MBR exFAT. A 100 MB loop device got a full format, and the random bytes before the partition were zeros afterwards. `scripts/e2e/format-drive.sh` (headless labwc, real drive by serial) formats through the dialog. Not done: NTFS is untested (`mkfs.ntfs` isn't installed here); the macOS path. |
| 2026-12-03 | USB ZFS pools: Eject exports, opening imports (follow-up to Format). `xx_sys::zfs`. A pool counts as removable only when every one of its disks is a udisks2 block on a removable drive (the same rule as Devices: removable, removable media, or USB); a pool with any internal disk, or a disk udisks2 doesn't know, is left as mountinfo shows it, so `tank` and `zpcachyos` are never touched. `zpool list -v -H -P` runs only when a removable drive holds a `zfs_member`. An imported removable pool is one Devices row (its top mounted dataset; child datasets get no rows of their own) with `Volume.pool`, a block and Eject; Eject leaves the folder, runs `pkexec /bin/sh -c 'zpool export "$1"' sh POOL`, then powers the drive off through udisks2. A busy export names the programs holding the mount, as a busy unmount does. A removable `zfs_member` that isn't in an imported pool is an unmounted row named by its label, one per pool GUID (udisks2's `IdUUID`); opening it imports by GUID with one pkexec script: `zpool import -d /dev/disk/by-id -o cachefile=none -N`, and if the top dataset doesn't already mount inside `/run/media/$USER/`, export and import again with that folder as the altroot (a foreign pool's `/NAME` lands at `/run/media/$USER/NAME`). Then only datasets with `canmount=on` whose mount point is inside that folder are mounted, `-o nosuid,nodev`, so a crafted stick can't mount over a system path or bring setuid files. Names and GUIDs read from a drive are checked against zpool's rules (a name starts with a letter; GUIDs are digits) before they reach pkexec, and they only ever arrive as positional arguments. Not automatic on plug-in: importing needs the admin password, and a polkit dialog appearing unasked when a stick is plugged in is the surprise the Format row removed. An exported pool that a window was showing is offered back through the existing "Mount" remedy, which imports it. `cargo run -p xx-sys --example zfs -- list/eject/import` drives the same calls. |
| 2026-12-03 | Rename the drive label (research.md Part 1). A volume's sidebar menu has "Rename…" when udisks2 knows its block, it isn't locked or a ZFS pool, and its type has label rules (`Filesystem::for_relabel`: vfat, exFAT, NTFS/ntfs3, ext2–4, XFS, Btrfs). The prompt starts with the current label; the typed one is checked with Format's per-filesystem rules (FAT32 becomes upper case) and set with udisks2 `Filesystem.SetLabel` off the UI thread. exfatlabel and ntfslabel refuse a mounted filesystem ("Device or resource busy"), and exFAT is the usual stick format, so `UDisks::relabel` then unmounts, sets the label and mounts again; the mount point follows the new label and a window inside follows it. A busy unmount names the programs holding it. polkit lets the active session relabel removable drives without a password; an internal drive may ask, since the user asked for it. F2 isn't bound: Places rows take no keyboard focus. Verified on the Generic stick: mounted exFAT "E2E STICK" became "XX RENAMED" through the unmount, relabel and remount path (`cargo run -p xx-sys --example format -- label SERIAL LABEL`); the dialog itself was checked by a GPUI test, not on screen. |
| 2026-12-03 | Two more kind icon sets, Sonoma and Graphite (owner request: icons that mirror macOS). Five macOS-style sheets were generated the way the first five were (`scripts/icons/gen.py`, nano-banana-2 through Meshy): Sonoma (Big Sur–Sonoma Finder), Liquid Glass (macOS 26), Graphite (dark mode), Aqua (Mac OS X) and Tinted (macOS 26 tinted); the sheets and a side-by-side `macos-candidates.png` are in `assets/kind-icons/reference-sheets`. The owner chose Sonoma and Graphite. Each has the same 86 icons as the other sets, made with `scripts/icons/gen_set.py` from crops of its sheet, reviewed on contact sheets and normalised (`normalize.py`); 512 px masters in `assets/kind-icons/<set>/512`, 32–256 px embedded (about 7 MB each, so the binary carries about 28 MB of kind icons). Prompt lessons, now in `gen_set.py`: per-style notes must not mention a folder, or pages grow folders behind them and folder badges; page and object prompts exclude folders, second pages and page corners; folder glyphs are debossed in the folder's own tone; the plain folder is told to be plain. Graphite's dark pages need a ground that differs from both the page and its glyphs, or background removal cuts them out: on charcoal it took the page fill, on light grey the light glyphs, so it is drawn on mid grey `#8c8c8c`; an opacity scan of each icon's core catches hollow results. No brand logos (the PDF icon is a page with a bookmark ribbon and seal). `IconStyle` gains `Sonoma` and `Graphite` (tokens `sonoma`, `graphite`; `bundled_set` is the token); View ▸ Icon style and Settings ▸ Appearance ▸ Icons list `IconStyle::ALL`, so both appear there. About 1,250 Meshy credits for the two sets (trials and regenerations included) and 30 for the five sheets. Check: `scripts/e2e/kind-icons.sh` now draws all six styles and checks the four bundled ones are in colour. |
| 2026-12-03 | Drive tools (research.md Part 1, Windows' Properties ▸ Tools). `xx_sys::drive_tools`: for a mount point, the drives under it (a ZFS pool's disks from `zpool list -v -H -P`, else the mount's source device, following LUKS to its drive), each drive's health from udisks2 SMART (ATA: `SmartFailing`, attributes failing now or in the past, bad sectors, last self-test; NVMe: `SmartCriticalWarning` and the `SmartGetAttributes` health log's `percent_used` and `media_errors`), temperature and power-on hours; the scrub status for ZFS (`zpool status`; no `scan:` line means never scrubbed) and Btrfs (`btrfs scrub status`); and TRIM only when every drive is known to be solid-state (ZFS `autotrim`, else whether `fstrim.timer` is enabled). Verdicts: Failing (the drive predicts failure, a SMART value past its threshold, an NVMe critical warning), Needs attention (remapped bad sectors, a failed self-test, an old threshold crossing, NVMe media errors or 90%+ wear), Good, Not reported (no SMART, as on most USB sticks). A scrub older than 35 days is flagged as overdue. "Scrub now" (`zpool scrub` / `btrfs scrub start`) and "Trim now" (`zpool trim` / `fstrim -v`) run through pkexec with the pool or mount as a positional argument; pool names are checked against zpool's rules. UI: Properties gets a Drive tab when the item is a volume's mount point (any folder costs only a mountinfo read), with Health, Integrity and Optimize sections, problem drives listed first; a mounted volume's sidebar menu has "Properties", which opens on that tab. Properties on `/` now shows "/" as its title. Not in this row: filesystem check/repair for ext4/exFAT/FAT (udisks2 `Filesystem.Check`/`Repair` need the volume unmounted) and starting SMART self-tests; both are §10 candidates. Verified read-only on this machine: `tank` (16 HGST disks: K1K4L1AD has 2 remapped sectors; last scrub 8 Feb 2026, 298 days ago), `zpcachyos` (never scrubbed, autotrim on, NVMe 1% worn), `/mnt/nvme` (weekly fstrim, 8% worn), the Generic stick (not reported), `/tmp` (no tab). Trim now ran on `/mnt/nvme` with the owner at the polkit prompt: `fstrim` trimmed 90.3 MiB in about 5 s (the weekly timer keeps it small), which the tab words as "Trimmed 90.3 MiB." (`cargo run -p xx-sys --example drive-tools -- --trim MOUNT`). Scrub now was not run (a `tank` scrub takes about 18 hours); Btrfs is untested (none mounted here). Check: `scripts/e2e/drive-tools.sh`, `cargo run -p xx-sys --example drive-tools -- MOUNT…`. |
| 2026-12-03 | Phone backlog (owner request: integrate iPhones as far as possible): `docs/phone-backlog.md` lists PH0–PH16, grown from research.md's "Phone in the sidebar". Research summary: USB pairing (usbmuxd, lockdown) gives device info, AFC (`DCIM`), app documents (house_arrest) and backups (mobilebackup2) with no root and no Developer Mode; libimobiledevice 1.4.0, GVfs AFC and KIO AFC are installed here. Wi-Fi needs a network-capable muxer whose Linux state is unclear. iOS 17+ tunnels matter only for developer services. Bluetooth (ANCS/MAP/PBAP/HFP) is left to other apps, AirDrop isn't reachable (Quick Share's bridge doesn't come to Linux), and iCloud Drive via rclone is P3 and experimental. Pure-Rust `idevice` vs libimobiledevice vs GVfs `afc:` FUSE paths is PH0's spike decision. No iPhone was connected while writing it. |
| 2026-12-03 | Send to (research.md Part 1). The item menu has "Send to ▸" after Compress: each mounted removable drive (copy into its top folder through the job engine; a drive the selection is already on is left out), "Other pane" when split (F5's copy), "Desktop (create link)" (a symlink per item through `UndoHistory::make_link`, named "name (2).ext" on a clash, never replacing anything; Ctrl+Z removes the last link), KDE Connect devices in reach with the share plugin (`shareUrls` with `file://` URLs; kdeconnectd shows the transfer), and "Bluetooth device…" through Plasma's `bluedevil-sendfile -f`, whose wizard picks the device. Devices and Bluetooth appear only when every selected item is a file; nothing is offered in the Trash. `xx_sys::send_to` decides the entries headless; the Desktop is `XDG_DESKTOP_DIR` from `user-dirs.dirs` (a desktop set to the home folder counts as none). KDE Connect devices, the Desktop and whether Bluetooth sending is installed are read on a background thread at startup and each time an item menu opens (`xx_ui::send_to`), so the menu never waits; a device paired a moment ago appears from the next menu. Not offered: Explorer's "Documents", "Mail recipient" and "Compressed folder" (Compress ▸ is already beside it). Checks: unit tests, a fake kdeconnectd on a private D-Bus connection (`crates/xx-sys/tests/kdeconnect_fake.rs`), a GPUI test of the entries, and `scripts/e2e/send-to.sh` (the Desktop link, the "(2)" name and its undo, files-only Bluetooth, and with `SEND_TO_DRIVE_MOUNT` a copy onto a real stick: passed on the Generic stick, file removed afterwards). Not tried with a real KDE Connect device (none paired here) or a Bluetooth send. |
| 2026-12-03 | plocate search backend (owner request; §5, §6.8, M8): beside Baloo, xxplorer can use plocate's index for name-only whole-tree searches, for owners who run plocate instead of Baloo. plocate indexes paths only and is refreshed by a timer, so every hit is `lstat`-checked, the database age is shown, and a live walk is one click away; content, tag and metadata searches never use it. Output is read with `-0` so names stay bytes. |
| 2026-12-03 | Share backlog N3, N4, N8 (owner request). Connect to Server is its own form: Favourites are the network places in `user-places.xbel` (+ and − replace the "Save in Network" checkbox) and Recent is the last 10 addresses that mounted (`xx_core::servers`, no passwords). The sign-in sheet's Remember hands the password to GVfs (`PasswordSave::Permanently`) rather than xxplorer writing to the Secret Service itself, so the stored entry is exactly GVfs's and GVfs finds it on the next mount; Dolphin's KIO keeps its own KWallet entries, so passwords aren't shared with Dolphin. Disconnect covers GVfs shares and fstab `user`/`users` mounts; Ctrl+E is the shortcut (no key in the Explorer preset, where Ctrl+E is search). Because GVfs unmounts under open files, Disconnect refuses while another program holds files on the share. Tabs in every window leave a volume before it is removed, and running jobs on it are asked about first. Checked by the loopback Samba tests (with a private gnome-keyring) and `scripts/e2e/share-n3-n4-n8.sh`. |
| 2026-12-03 | Windows keymap (research.md Part 1) filled out: the Explorer preset adds Alt+Shift+P (Explorer's details pane; xxplorer's inspector is both panes), F3 search, Ctrl+D to Trash and the Ctrl+Shift+1–6 layout keys (1–4 icons, 5–6 list; each also bound as its US shifted symbol, `ctrl-^`, as Settings' `ctrl-<` is). F3 leaves split view with no key rather than relying on the shell context shadowing Workspace's F3. Explorer's F4 opens an address history dropdown; here F4 edits the location bar, which completes but has no history list. A GPUI test checks that no preset binds one key to two actions in the same context (keys in nested contexts are GPUI's normal shadowing, not checked). |
| 2026-12-03 | Developer clean-up (the owner's request; `docs/research.md` Part 2, idea 6). A third list tab in Disk Usage, "Clean up", not a separate view: it reads the scan already made, so nothing is walked twice (`xx_du::devclean::find`, one pass, 13 ms over the owner's 1.4 M-item `~/Projects`). A folder counts only when its project says so: `target/` beside `Cargo.toml` or `pom.xml`, `node_modules/` and `.next/` beside `package.json`, `build/` and `.gradle/` beside a Gradle build, `.tox/` beside a Python project, any `__pycache__/` (one row per project), a folder holding `pyvenv.cfg` or `CMakeCache.txt`, and the shared Go, Maven, Gradle and Xcode caches at their usual places. A folder that itself holds sources (`.git`, `Cargo.toml`, `CMakeLists.txt`, a Gradle, Maven or Python project file) is never offered, so an in-source CMake build or an odd crate named `target` is safe. The Trash, `site-packages` and `.git` aren't looked into. "Touched" is the newest file outside build output and `.git`, so a fresh build doesn't hide an abandoned project. Actions: Trash (one click, undoable; the notice says the space returns when the Trash is emptied), Delete permanently, and the project's own clean command when its program resolves (`PATH`, then `~/.cargo/bin`, `~/.local/bin`, `~/go/bin`): `cargo clean --manifest-path … --target-dir …` run from `/` (so a `rust-toolchain.toml` can't trigger a toolchain download), `mvn clean`, `cmake --build … --target clean`, and `go clean -cache`/`-modcache` with `GOCACHE`/`GOMODCACHE` set to the listed folder; no shell, confirmed like a permanent delete, then that folder's parent is rescanned and the space freed reported. No Gradle or npm command: Trash does the same without running project code. |
| 2026-12-04 | Richer previews (the owner's request; `docs/research.md` Part 2, idea 21). The new headless `xx-preview` crate reads, and the preview pane and Quick Look draw (`xx_ui::shell::rich_preview`): SQLite (tables and views with row counts, then the first 1,000 rows of the chosen one), JSON/YAML/TOML as folding trees, CSV/TSV as a table (delimiter sniffed, RFC 4180 quotes), `.desktop` and systemd units explained in sentences, STL/OBJ/glTF/GLB models turned by dragging (double-click resets), fonts as a waterfall (`xx_thumb::font_waterfall`, through resvg like the thumbnails), archives as their file list in the pane, and hex for binaries nothing else reads. Detection is by MIME type, then extension. Parsing stays in-process rather than in the §6.3 helper: every reader is pure Rust except SQLite, and each has limits instead: 16 MB read for trees, tables and explanations; 200,000 tree nodes; 50,000 rows × 200 columns; 256 MB and 4M triangles for models; 1 MB of hex. SQLite opens read-only with `query_only` and `trusted_schema = OFF` (a view can't call side-effecting functions), counts get 500 ms together and a table read 2 s, then the statement is interrupted. YAML is read as events, so aliases are shown as "(alias)" and never expanded (no billion laughs); glTF loads external buffers only from beside the file, never through `..`. Models render on the CPU (a z-buffer rasterizer, two-sided Lambert shading), so no GPU path is needed for a preview. Trees, tables and explanations have a "Source" button in Quick Look that shows the plain text instead. New dependencies: `base64` (glTF data URIs) and `yaml-rust2` (serde_yaml is unmaintained; yaml-rust2 exposes the event parser). Not yet: sorting or filtering the CSV/SQLite grids, search in trees, textures and vertex colours on models, keyboard turning of a model. Check: `xx-preview` unit tests, `rich_preview` tests in `xx-ui`, and `scripts/e2e/rich-previews.sh` (ten Quick Looks and four inspectors). |
| 2026-12-04 | Baloo and plocate search backends (the owner's request; §6.8, M8), built from the §6.8 design and the 2026-12-03 plocate row. `xx_search::index` (headless): detection (`baloosearch6`/`plocate` on `PATH`; Baloo only when `baloofilerc` doesn't turn indexing off and `$XDG_DATA_HOME/baloo/index` exists; plocate's database at `/var/lib/plocate/plocate.db`, plus whatever `LOCATE_PATH` adds, as plocate itself reads it), coverage (Baloo's indexed and excluded folders, hidden files, content indexing; `updatedb.conf`'s PRUNEPATHS, PRUNENAMES and PRUNEFS), the query for each, and the run. Trust: every path an index returns is kept only if it is below the search folder, still exists (`lstat`), isn't hidden when hidden files are off, and matches the whole query as a walk would test it, so an index can miss files but never show wrong ones. The folder is resolved through links for the lookup, and hits are shown under the folder as opened. plocate gets the search folder as one of its ANDed substring patterns plus the literal parts of the name terms (names, glob literals, one extension, `path:`), so even a deep folder answers in about 25 ms; it never answers tag or content searches, or queries with no name part. Baloo gets `filename:` words, extensions (ORed), `tag:"…"` and content words with `-d FOLDER`; it matches word starts, so `port` doesn't find `report.pdf` from Baloo. Programs run without a shell; plocate's output is NUL-separated bytes; a cancelled search kills the program; plocate's exit 1 with nothing on stderr means no match. Setting `[search] index` (Settings ▸ Search with): **auto** (default) uses Baloo where it indexes the folder (it is live) and plocate only for searches of home or above (its database can be a day old and a smaller folder walks quickly); **baloo** or **plocate** use that index wherever it can answer and otherwise walk, saying why in the status bar; **walk** never uses one. The status bar says which index answered and how old plocate's database is, with "Search live" to walk the folder instead; `Locations` ends the search location with `#baloo` or `#plocate`. On the owner's machine (Baloo off, plocate's daily timer): `Cargo.toml` in home took 0.55 s from plocate against 55 s walking (609 vs 610 hits, the missing one newer than the database). Not yet: a keyboard way to Search live; Baloo's own exclude filters (`*.o`, `node_modules`…) and non-UTF-8 names it can't print are simply missing from its results; `PRUNE_BIND_MOUNTS` isn't checked. Checks: `xx-search` index tests (config parsing, coverage, query translation, choice, filtering with a fake index program, failure and cancel), a config test, and `scripts/e2e/search-index.sh` (a private Baloo and a private plocate database: five steps). |
| 2026-12-04 | Permissions doctor (the owner's request; `docs/research.md` Part 2, idea 29). When something is refused, xxplorer says why and offers the fix when there is a safe one. The headless `xx_core::access` replays the kernel's checks: `x` on every folder on the way; then the item's mode bits for the class that applies (owner first, even when group or others would allow more), or its POSIX access list (`system.posix_acl_access`: named users and groups, the owning group's own entry, and the mask); the immutable and append-only attributes (`statx`); a sticky folder (only an item's owner or the folder's may remove it); a read-only mount (`/proc/self/mounts` and `statvfs`); FAT, exFAT and NTFS drives, whose permissions come from mount options so chmod can't help; then, when everything allows it, a network share (the server decides) or an enforcing SELinux (with the item's label) or a confined AppArmor profile. It only looks. Findings are a sentence, the facts behind it (mode, owner, group, which class applied, a mask that cut an entry), and the chain from `/` to the item. Fixes: a chmod that gives the owner the missing bits, only for items the user owns, applied only if the mode and owner are still what was checked (never through a link); for the immutable attribute, a `sudo chattr` command to copy; nothing is ever run as root (an admin mode is M8). Where: a refused folder's bar now says why (the doctor runs off the UI thread) and offers Why?, whose dialog has Go up, Fix it (then the folder reloads) and Close; a copy, move or rename card whose error is EACCES, EPERM or EROFS offers Why?, checking where the item goes first, then removing it from where it was (a move), then reading it, and Fix it retries the job. Not yet: Trash and Delete permanently failures, and errors from other places (New Folder, Properties) don't offer Why?; NFSv4 ACLs aren't read; group membership is the process's (a group added since login doesn't count, which matches what the kernel does). Checks: `xx_core::access` tests (a fake filesystem for owners, groups, access lists and masks, mounts, immutable, sticky, drives, servers, security modules; the ACL byte format as `setfacl` writes it; a live chmod fix), a GPUI test of the bar, and `scripts/e2e/permissions-doctor.sh` (five steps). |
| 2026-12-04 | Share backlog P1 finished: N6, N7, N9, N10 (`docs/share-backlog.md` has the details). **NFS is read-only through GVfs for now** (the owner's choice, following the N0 decision): Connect to Server mounts `nfs://` through GVfs with no root, lists a server's exports, and words its errors by asking the server itself first (`xx_sys::nfs`, a small ONC RPC client for the portmapper and MOUNT's EXPORT, since GVfs reports every NFS failure as "Mount point does not exist"). Writes are refused in the job engine for any path in a GVfs NFS mount (`xx_core::shares`, a lexical check), because GVfs NFS hangs on in-place writes and never times out; the kernel client through the mount helper (N16, M8) lifts this. Friendly names start the breadcrumb and title at the share ("media on nas"), from the GVfs mount or, for NFS, from the address typed; real paths stay everywhere else. Network folders list on threads of their own with deadlines (`xx_core::worker`), folder watches no longer block the caller (`xx_watch` applies them on its own thread), and after 15 s a bar and one notification per server say it isn't responding, with Disconnect. Resume and NetworkManager reconnection recheck shares and remount without asking (`xx_sys::wake`). `smb://` and `nfs://` links run Connect (`.desktop` scheme handlers; `install-local.sh --default` sets them). Not yet: automatic remount seen on a real suspend; Properties' reads on shares still use the shared pool. Checks: unit tests in `xx-sys`, `xx-core`, `xx-ops`, `xx-watch`; a GPUI test of the names; `scripts/e2e/share-nfs.sh` (six steps, loopback NFS in a private namespace) and `scripts/e2e/scheme-handlers.sh`. |
| 2026-12-04 | Linux app icon uses the approved blue Graphite artwork. The editable source is `assets/icons/dev.xxplorer.Xxplorer.svg`. The nine hicolor PNGs use the existing desktop icon ID. The 256 px file is also embedded in the release binary for About. Cargo builds do not write into the user's icon theme. The existing `scripts/install-local.sh` installs the launcher assets without changing file-manager defaults unless called with `--default`. |
| 2026-12-04 | Match Snail’s launcher scale: the blue Graphite SVG viewBox now hugs the outer tile instead of reserving 8 units of transparent padding on each side. The mark fills the available KDE icon slot without changing the artwork or panel settings. All nine hicolor sizes are regenerated from that SVG. |
| 2026-12-06 | Backlog v2 (owner request): `docs/backlogv2.md` lists V1–V23, features Explorer, Finder or Dolphin have that no other backlog schedules. P1: drops on the path bar and dragging it (V1), Copy to ▸ / Move to ▸ (V2), New Folder with Selection (V3), Show Original and Open File Location everywhere (V4), duplicate, detach and merge tabs (V5). P2 adds Quick Look grid and playback, a Gallery view mode, folder icons, mounting disk images, metadata editing, column filters, search tokens, Search For places, conflict compare, redo, wallpaper and print, and a screen-reader spike. Items already planned elsewhere are listed at its end, not repeated. |
| 2026-12-06 | Convert backlog (owner request): `backlog-convert.md` turns the design canvas's Convert video and Convert images boards into epics E0–E12 with stories CV-001… (ID, priority, effort, dependencies, acceptance). Proposals still to decide (CV-004): ffmpeg rather than HandBrakeCLI for video, the `vips` CLI plus `cjxl` for images, every tool out of process with no shell and `file:`-anchored names, and hardware encoders only after a test encode. The boards' "RTX 3090 · NVENC" group is wrong for the owner's machine (Radeon RX 9070, so VAAPI) and is to be generated from the probe (CV-103). Scheduled as M8-or-later, outside the current milestone. |
| 2026-12-06 | Convert D1: External libvips for image loading/resize and most savers. Use cjxl for JPEG XL (the vips JXL saver is untrusted in 8.19); keep libheif-backed HEIC and AVIF through vips until a fidelity fixture requires another path. Gain-map/16-bit profile claims remain gated. |
| 2026-12-06 | Convert D2: FFmpeg for all video conversion. Only mapped filters are shown; HandBrake-only controls remain out of this backend. FFmpeg accepts only local, self-contained demuxers for conversion. |
| 2026-12-06 | Convert D3: MP4, MKV, WebM; default H.264/MP4 or 10-bit HEVC/MKV for a detected 10-bit HEVC source. The automatic audio defaults are AAC for MP4/MKV and libopus for WebM. Libopus can be selected for all three containers, with a compatibility note for MP4. |
| 2026-12-06 | Convert D4: VAAPI and NVENC are opt-in and appear only after a bounded per-device encode succeeds. Probe at 640 × 360, above the RX 9070's minimum width for HEVC/AV1. See [spike results](spikes/convert/RESULTS.md). |
| 2026-12-06 | Convert D5: The audio table resolves input audio ordinals to explicit output rows. Each encoded row uses stream-scoped FFmpeg options, volume gain and a bounded 1.5–3.0 compressor ratio. Passthru bypasses processing, and auto passthru falls back when the container or selected processing prevents copying. Legacy shared-track preset settings still load unchanged. |
| 2026-12-06 | Convert D6: M8 scope, implemented on direct request without changing the current daily-driver milestone. |
| 2026-12-06 | Convert D7: Sync the complete stage and use strict same-filesystem no-replace publication, with no empty final-name reservation. Overwrite locks a batch Undo journal and records the matched old file's Trash path before moving it. Undo moves a matching converted version to Trash, restores the old file without replacing anything, and also restores any originals trashed by the batch. A target that aliases a source or changes while encoding is refused. A late arrival after Trash wins the name. Saved presets do not inherit Overwrite. |
| 2026-12-06 | Convert D8: Web/Email/Share strip source metadata including GPS, retaining embedded colour where supported. Archive keeps image metadata. Video copies only selected date/camera/location fields and safe audio language tags, not ambient stream or container metadata. Location is separately opt-in. Authors can set a per-output title and keep clipped source chapters or generate evenly spaced chapters through a private FFmetadata input. Mtime is separate and preserves Gallery ordering. |
| 2026-12-06 | Convert D9: One video geometry planner resolves storage and display size using the source's display matrix and sample aspect ratio. Resolution tiers cap both axes in display orientation and don't enlarge. Only Custom can enlarge or change proportions. Square pixels are the default, Automatic retains the oriented source pixel aspect, and Custom sets the ratio explicitly. Re-encoding applies source orientation before explicit rotation and flip. Passthru preserves the original display matrix. |
| 2026-12-06 | Convert D10: Crop in source display orientation before explicit rotation, flip and scaling. Automatic takes the median edges from ten bounded `cropdetect` seeks in the selected range. Conservative includes all usable picture boxes. Dark samples with no reliable picture are ignored, and the all-dark case keeps the frame. Legacy presets and built-ins keep their original framing (None) until crop is selected. Preview results are advisory and the job measures the active source again. |
| 2026-12-06 | Convert D11: Probe installed FFmpeg filters separately from encoders. Filters use typed settings and validated numeric thresholds. Field matching precedes deinterlacing and decimation. Use zscale plus Mobius for HLG/PQ to BT.709 SDR, discarding stale HDR side data on this path. Automatic enables tone mapping for 8-bit output, while a saved override travels with the preset. Explicit HDR gamut changes retain the source transfer unless tone mapping is selected. SDR colorspace conversion prefers the probed input tags and uses a tagged SD/HD fallback when they are absent. |
| 2026-12-06 | Convert D12: Map subtitle rows explicitly. Keep native Matroska subtitle formats when possible and transcode text for MP4 or WebM. Convert imported and trimmed text cues through bounded ASS preparation so cues crossing a trim edge are clipped and rebased. Only a generated ASCII stage alias crosses the libass filter boundary. Bitmap tracks can be kept in Matroska, and text burn-in needs an encoder rather than video passthru. Saved presets never carry specific subtitle rows or sidecar paths. |
| 2026-12-06 | Convert D13: A shared video range editor uses source-relative Time and Chapters bounds, or a cancellable FFprobe index of real presentation timestamps for Frames and keyboard frame steps. The last frame shown in the UI is inclusive. The encoder uses the next timestamp as the exclusive endpoint, keeping microsecond precision in `-ss`/`-t` while existing consumers read rounded milliseconds. Presets clear range state. Fourteen evenly distributed previews reuse the bounded FFmpeg frame helper, and the playhead preview is debounced. |
| 2026-12-06 | Convert D14: A bitrate job can run two full passes with x264, x265, SVT-AV1 or libvpx VP9. A clean stage holds the encoder's private statistics and both passes use the same frame graph and trim. Analysis writes to the null muxer without audio, soft subtitles or chapters, and only pass two can publish. Require nonempty stats and an unchanged source. Turbo changes the first-pass setup only for x264, x265 or libvpx. SVT defines its own analysis speed. Driver-local hardware rate control is not presented as two full passes. |
| 2026-12-06 | Convert D15: The Video tab estimates CQ in a cancellable background worker with the real picture, sound and mux settings. Use a single encode for cuts up to six seconds or three separate samples centred in equal thirds. When similar-size samples are dominated by startup keyframes, add a bounded 12-second calibration to capture normal inter-frame compression. ABR uses requested rates and measured copied-audio bytes when available. Passthru uses measured selected stream payload. The source card uses the actual whole file size or sums timed video and audio packets for a cut without prorating headers. Forecast encodes never publish or touch the destination. |
| 2026-12-06 | Convert D16: Tune, Profile and Level are typed encoder settings. The profile chooser lists only the variants actually probed for each hardware device. Fixed 4:2:0 profiles follow the bit depth: HEVC Main or Main 10, AV1 Main for both depths, VP9 Profile 0. Level selection checks encoded geometry, requested or reported FPS and requested bitrate. Auto remains the default and is required for x264 RF 0. x264 uses capped VBV when a level is requested. Software x265 uses main tier and merges level and first-pass controls in one native dictionary. Explicit levels check the known settings rather than certifying a finished bitstream. |
| 2026-12-06 | Convert D17: Extra options store a per-encoder numeric allowlist rather than general FFmpeg arguments. Parse them into native encoder dictionaries or video-scoped AVOptions, with no paths or overrides for input, output, codec, profile, level or pass statistics. A cancellable private one-frame encode uses the selected video range, geometry, filters, rate and encoder before enabling either queue action. Native diagnostics can fail validation even if the tool exits zero. Quick presets use the same check, and the worker rechecks before writing to the destination. |
| 2026-12-06 | Convert D18: Image geometry plans from the decoded header. Crop in source coordinates after optional EXIF orientation, then rotate and flip, take any centred Fill crop, resize with the chosen kernel and sharpen only after a real resize. Store crop fractions (and the travel anchor for fixed ratios) so a batch can apply the same selection to differently sized photos. Fill with Never enlarge keeps the aspect but may return a smaller box. Libvips reads original bytes via a private alias with its untrusted-loader filter on. Enable the native .v loader only for intermediates the app generated in that private stage. Presets saved before this change still use their existing thumbnail and lossless JPEG XL paths. |
| 2026-12-06 | Convert D19: Image Fit measures the entire production encode including opted-in metadata, then makes bounded display proxies. For 100% and 200%, pan a viewport in transformed output-pixel coordinates and encode only the visible pixels. Keep the measured whole-file size when zooming. Without a whole measurement, estimate from sample bytes per pixel. Batch cards extrapolate using planned output areas and label the total as an estimate. The generated mixed-content corpus shows where the single-photo model misses the accuracy target. |
| 2026-12-06 | Convert D20: Image capture EXIF, GPS, XMP captions/keywords/ratings, embedded thumbnail and file mtime are independent. The XMP switch also controls the xxplorer tags xattr. Sharing defaults keep basic capture EXIF and descriptive XMP but exclude GPS and thumbnails. Rebuild the selected packets in a private generated libvips header instead of trusting source metadata wholesale. Strip metadata inside JPEG thumbnails. If a HEIF source has a native thumbnail instead, verify the primary image's thumbnail with heif-info and re-embed that image as a JPEG preview in EXIF. Location keeps opted-in coordinates from XMP only when the same fields are absent from EXIF. Use a supervised Exiv2 read/write step for TIFF EXIF that libvips does not round-trip. Capture/apply occurs before publication and in the Fit preview. Keep original legacy preset semantics and the lossless Archive JPEG XL path. |
| 2026-12-06 | Convert D21: The Colour tab uses ICC transforms through supervised libvips/LittleCMS. Generate deterministic sRGB, Display P3, Adobe RGB and ProPhoto packets, read embedded ICC before falling back to tagged CICP or assumed sRGB, and normalize comparison proxies for SDR display. Grayscale neutralizes Lab chroma. Auto levels stretch the 1st–99th percentiles of Lab lightness without changing alpha. Only JPEG uses the custom matte. libvips drops gain maps, so use avifgainmaputil for verified AVIF and Ultra HDR JPEG input. Keep renders and applies matching geometry to both endpoints, re-encodes the gain map in AVIF, and verifies that it retains the original HDR display headroom, even if clipping or cropping removes the brightest pixels. Tone-map renders SDR from the gain map. Native HEIF gain maps and unsupported embedded ICC gain-map profiles cannot take the Keep or Tone-map paths. |
| 2026-12-06 | Convert D22: Store typed image bit depth, chroma, alpha, progression and backend options separately from colour and metadata. The Format tab shows native scale values for WebP Method, AVIF Speed, JPEG XL Effort, HEIC Preset and PNG Compression. Probe both libheif plugins with actual encodes and enable 4:2:2 JPEG only with ImageMagick. Only the 4:2:2 JPEG path sends generated PNG pixels to ImageMagick. Apply requested precision and flattening before encoders, keep gain-map output depth and chroma in sync with the Format tab, and leave unsupported native HEIC depth maps and TIFF layers disabled. Reversible JPEG XL requires an original JPEG, Lossless mode, the recompression option and an unchanged-pixel, all-metadata policy. Test all six image presets, including Adobe RGB TIFF with actual 16-bit samples. |
| 2026-12-06 | Convert D23: Keep the original video preset IDs for recents and order the seven software presets by the Blackbird groups. Build hardware presets per tested encoder, bit depth and GPU, never as a fresh default. Surround adds a 5.1 AC3 track only where the source already has at least six channels, alongside the stereo track. Discord Small budgets the selected range at 350 kb/s video plus one 64 kb/s AAC track, without silently cutting clips longer than two minutes. For Peak frame rate, keep at most one frame per requested time slot and delay only selected frames too close to their predecessor. This maintains the cap without the old 36-to-18 fps over-drop or changing slower VFR timestamps. |
| 2026-12-06 | Convert D24: Resolve a filename pattern before publication. `{name}` keeps the source stem's bytes, `{n}` starts at one in selection order, `{date}` uses the photo's EXIF calendar date or the video's creation date in UTC, and untagged media use mtime in UTC. An explicit date token still applies when the output drops metadata. `{w}` and `{h}` use the encoder's geometry after crop, orientation and resizing. The unchanged-media path uses the original displayed dimensions. The extension comes from the selected format. The sheet uses a cancellable, read-only preflight and shows the name before conflict suffixes. The worker reruns collision checks before making destination folders and checks the source identity from probing through publication for names that depend on metadata. Keep native folder choices as byte paths and keep reading old text folder settings. |
| 2026-12-06 | Convert D25: File drops resolve native byte paths off the UI thread. Append readable images in drop order and ignore aliases of already selected paths. A video drop prepares one replacement and requires confirmation. Keep the output and encoding controls, reset source-dependent range and track selections, and attach subtitles dropped alongside the new clip only after confirmation. Both queue actions capture the sheet's current paths, not the opening selection, and rerun the name preflight after a source change. Add `patches/gpui-pre-linux-0.3.5-file-drop-input.patch` to the existing local GPUI patch script. Native Wayland drops now select pointer input before GPUI's hover hit test, including when Ctrl+Shift+E opened the sheet. No GPUI or mkit version change. |
| 2026-12-06 | Convert D26: Persist waiting conversions in their own table in the workspace's `state.sqlite`, with byte-exact native paths, versioned settings, and stable ordered IDs. A worker serializes the writes, and a separate lock gives one process ownership of the queue. Operations dispatches one video or image batch at a time per kind. A worker commits removal of a waiting record before starting any media work, so a crash cannot cause an interrupted encode to replay. Queued cancellation removes the saved request before removing its card. Restart shows a Restore queue or Discard waiting choice, and neither runs work without confirmation. Explicit multi-instance sessions keep their queue in memory, consistent with the window-session opt-out. |
| 2026-12-06 | Convert D27: Bound an image batch to half the available CPU threads, with a minimum of one worker. Each worker stages, validates and syncs one output privately. The coordinator alone checks the source again, publishes and writes Undo, so a finished image can publish even if an earlier image is slower. The final output list stays in selection order. Cancel or failure stops and joins all workers without touching sources or already published outputs. The card and Plasma use the same status text for image throughput, video fps and time left. |
| 2026-12-06 | Convert D28: Conversion results have their own actionable desktop notice, even when Plasma already tracked the job. Show in folder uses the actual published byte paths, including numbered outputs. A batch selects the outputs alongside the first one without opening every destination folder. On failure the notice shows the last four diagnostic lines while Copy details writes the full captured error chain, using the existing native Wayland clipboard path when the app has no focus. Cancellation stays quiet. Notice actions are bound to the server's unique D-Bus name and returned notice ID. Other file operations keep their existing fallback notification behavior. |
| 2026-12-06 | Convert D29: The app starts a timer only when the publishing FFmpeg process is about to run. After one minute of running time across its passes, ask logind for a non-interactive sleep-only block with reason Converting video. Pause releases the lock without resetting the running time. Resume reacquires it if the threshold was reached. Finish, cancellation or failure closes the descriptor, including a grant that arrives late. Missing or denying logind is non-fatal. The headless engine, image jobs, probes and previews do not acquire a lock. |
| 2026-12-06 | Convert D30: Import HandBrake JSON through the Video preset header. Review each preset and the settings that were skipped before saving a single catalogue update. Support typed software encoders, rate controls, frame rate, geometry, filters, chapters and source-relative audio recipes. Report unsupported codecs, device choices, advanced options and source-specific rules without passing them to FFmpeg. Duplicate names get numeric suffixes. |
| 2026-12-06 | Convert D31: Separate the selected image preview from the batch size card. Measure every output for batches of up to 12 images. For larger batches, group by input format and compressed bytes per pixel adjusted for resize, then measure at most 12 whole outputs and scale within each group by output pixel area. Temporary samples omit display rendering and never touch destinations. Mark extrapolated totals with an approximation sign. |
| 2026-12-06 | Drags out of Ark (owner report: Ark's drags were refused). Ark offers no `text/uri-list`, only the D-Bus name and object path of an `org.kde.ark.DndExtract` service, and the target calls `extractSelectedFilesTo(folder)` (as KIO's DropJob does for Dolphin). gpui-pre 0.3.5's Wayland drop handler accepts only `text/uri-list`, so a **local patch to gpui-pre-linux** (`patches/gpui-pre-linux-0.3.5-ark-dnd.patch`, applied by `scripts/patch-gpui.sh` into gitignored `third_party/gpui-pre-linux`, with a `[patch.crates-io]` in the local `.cargo/config.toml`, as for mkit) accepts Ark's offer. It hands the offer over as one `ExternalPaths` entry that can never be a real path (it starts with NUL). `xx_sys::ark_dnd` parses it, and `Shell::drop_files` asks Ark to extract into the drop folder (refusing Trash and read-only shares). Without the patch, behaviour is unchanged. X11 isn't patched. Owner-verified on KWin. Rerun the script after any GPUI bump. |
| 2026-12-16 | macOS system integration (MAC-H2 to H5, H7, H9). **H4:** a running job (not a paused one) holds a `NSProcessInfo` activity, user-initiated and allowing display sleep, so the Mac doesn't idle-sleep and App Nap leaves it alone; `pmset -g assertions` shows it. **H3:** the Dock tile draws the app icon with a bar for the jobs' mean progress, and a count for more than one; it is redrawn only when the percentage or count changes. Copies and moves publish `NSProgress` on what they write (up to 16 items a job), so Finder shows it; rows show a thin bar while another app publishes progress on an item in the folder shown, polled once a second. **H5:** GPUI's app delegate has no `applicationShouldTerminate:`, so `xx-sys` adds one to its class at startup; it cancels and asks only while a job runs, which covers ⌘Q, the Dock, log out and restart; the journal still resumes a forced quit. **H2:** the notification centre replaces D-Bus on a Mac, only while no xxplorer window is in front (the delegate also hides notices that arrive while it is), so Focus applies; Show selects what a job wrote, Undo undoes it, from a new card if the old one is gone. **H9:** an app menu item writes two shell scripts marked as xxplorer's into the first writable of /usr/local/bin, /opt/homebrew/bin, ~/.local/bin; `xxplorer PATH` uses `open -a`, which hands the paths to the running app. **H7:** a system Service, "Open in xxplorer", rather than a Finder Sync extension, which would need an Xcode-built appex; it has no toolbar button. **H1** waits: trying it means setting `NSFileViewer` for the whole account. |
| 2026-12-16 | macOS install and permissions (MAC-P7, P3, P2). **P7:** `install-macos.sh` installs into `~/Applications` (or `XXPLORER_APP_DIR`, which also skips re-registering with Launch Services): the new app is copied into a hidden folder beside the old one, so the swap is two renames on one disk, and must pass `codesign --verify` and start with `--version` first; the old app goes to the Trash rather than being deleted, so a bad build can be put back by hand. It doesn't quit a running copy: that needs Apple events. **P3:** purpose texts for every protected place the app opens; the local-network one is for macOS 15's prompt on SMB and `xs://` servers. **P2:** on a Mac EPERM on a folder means privacy protection (plain permissions give EACCES), so it becomes its own problem kind; the Settings page is chosen by path (Files and Folders for the places macOS asks about one by one, Full Disk Access otherwise). Full Disk Access is detected by opening the system's TCC database, which only such apps may. |
| 2026-12-16 | Background tint for the dark themes (Settings › Appearance › Background, `appearance.tint`): the theme's own (default, unchanged), Neutral, Blue, Violet, Green, Teal, Red or Brown. Asked for "barely noticeable": a first pass that kept Blackbird's brightness and moved a channel 4 of 255 was too light and too coloured, so a chosen tint takes the backgrounds to 45 % of the theme's brightness (#101214 becomes #080808) and leans the hue by at most a quarter of the grey and never more than 2 levels of 255 (red sidebar #0d0a0a, brown #0d0b0a). Borders keep their brightness, so panes still stand apart, with the same capped tint; text, accent and the light and high-contrast themes are untouched. The kit's tokens are tinted before mkit and xxplorer's palette are built from them, so every surface agrees. |
| 2026-12-16 | Gallery zoom and thumbnail reuse. Over the Gallery page the status bar's zoom slider (and Ctrl+=, Ctrl+−, Ctrl+0) used to zoom the `~` listing hidden underneath; it now steps the Gallery's thumbnails through 64–320 units (10 steps; S, M and L are three of them) and the size is remembered as `[gallery] size`. Thumbnails: the on-disk cache was already reused (597 of 600 on the Mac were current), but two things made them look regenerated. A size step the view hadn't asked for showed the kind's icon until the new one came, so now a larger thumbnail already made serves at once and a smaller one stands in meanwhile. And a cache hit waited for one of the 4 (Mac 8) helper slots behind thumbnails being drawn, so lookups now have their own lane of 16 and only misses queue for a helper. |
| 2026-12-16 | Applications shows Apple's own apps (macOS). Since 10.15 they live in `/System/Applications`, and Finder lists them in `/Applications` as if they were there; xxplorer listed the folder as it is on disk, so 21 of about 70 apps showed. A listing of `/Applications` (and `/Applications/Utilities`) now adds the items of `/System/Applications` (and its Utilities) under their own paths, the folder's own item winning a name both have (Safari's link, Utilities). Only the listing merges: watching, the Folders tree and the trash work on the real folder, and Apple's apps can't be changed anyway. |
| 2026-12-16 | Make all Gallery thumbnails. The first time the Gallery opens, a bar offers to make thumbnails for every photo and video in it now (Make thumbnails, Not now); either answer is remembered as `[gallery] offered`, and the Gallery's menu keeps "Make all thumbnails". The set is a third lane of the thumbnail queue, served only while nothing on screen or just ahead of it waits, so scrolling stays first; thumbnails already in the cache are skipped by the same lookup lane, and the bar shows "Making thumbnails… N of M" with Stop. The Mac's cache limit went from 1 GB to 4 GB, as about 10,000 photos at the Gallery's sizes outgrew it. |
| 2026-12-16 | Draft mode, the first try (backlog-experimental.md LAB-1; `spikes/draft-mode/RESULTS.md`). A draft is a list of steps (new folder, move or rename, trash) on paths as the draft has them, kept in `~/.local/state/xxplorer/draft.json` and on again at the next start; panes list a drafted folder from the real one plus the draft's changes, marked in List view. Apply runs each step through the operation it would have been (folder, rename job, trash), so conflict checks, journals and Undo are the usual ones; each item must still be the same device and inode, and after every step the rest of the draft is rewritten against the disk and saved, so a stopped Apply leaves exactly what is left. Copy, link, alias, Duplicate, new files, Delete for good and Redo wait while drafting; moves to another drive are refused. Undo after Apply takes back one step at a time: grouping the steps' journals as one Undo needs a record in `xx-ops` and is the next piece. |
| 2026-12-16 | Paste from another computer, the first try (backlog-experimental.md LAB-12; `spikes/lab12-paste-from/RESULTS.md`). An explicit menu item, not a shared clipboard: you name the computer, which keeps it obvious where a paste comes from. It asks over the user's own `ssh` (BatchMode) with `xxplorer --copied`, which prints that machine's name, cut or copy and the paths as bytes, and ends without a window; the remote script runs only a binary holding the marker `xxplorer-copied-v1`, so an older xxplorer never opens a window instead. The files come over Connect to Server's SFTP mount as an ordinary copy job; a cut there is a copy here. Not `xsend`, which only pushes to a listening `xrecv` and has no "what is copied" question; its pairing is the way to both directions without ssh. |
| 2026-12-17 | Linux menus (V3, V4). New Folder with Selection is Ctrl+Alt+N on Linux in every key preset, with a menu item for a selection; the folder is renamed only once the moved items have left the listing, so the rename field never jumps. Show Original is Ctrl+Alt+R on Linux (Disk Usage's "Show in its folder" too); for a search result it is "Open file location", as Dolphin names it. Repoint a symlink = trash the old link and make a new one of the same name, recorded as one Undo step of kind Link: Undo puts the old link back, Redo replays both steps, and Redo no longer calls a name taken when the same batch trashes it first. |
| 2026-12-17 | Sidebar options (S32): usage bars on by default; system mounts and empty drives off. Both lists are kept apart from the volumes list, so "which volume holds this path" (free space, Properties, trash rules) still answers with the real disk, and they are only added to what the sidebar shows. System mounts are on-disk mounts outside `/`, `/proc`, `/sys`, `/dev`, `/run`, `/snap`, `/tmp`, squashfs and network types, labelled by their full path; empty drives are udisks2 drives with removable media and none in. |
| 2026-12-17 | Per-folder and global views (S15). Global mode is the existing "Use these settings for all folders" and keeps every folder's own view, so switching back restores them. "Apply to all sub-folders" (Dolphin's) rewrites the views of folders below that have one; folders below without one take the last-used view anyway, so nothing else is needed. "Forget All Folders' Views…" asks inline, and its Undo lasts until xxplorer quits (kept in memory, not on disk), restoring only folders that haven't been given a view since. |
| 2026-12-17 | Size units (S5, Linux): Decimal stays the default, as the design writes sizes and today's look; Binary (KiB) and As Plasma are offered. As Plasma follows KFormat: binary IEC unless kdeglobals has `[Locale] BinaryUnitDialect` (1 JEDEC: KB of 1,024 bytes, 2 metric), re-read live with the other kdeglobals settings. The style is a process-wide atomic that `format_size` reads, like the UI scale, so its 90-odd callers (list, status bar, Properties, jobs, Disk Usage, previews) need no change. One fix rode along: a value that rounds to the next unit moves up ("1.0 MB", not "1000.0 KB"). The Mac keeps Finder's format. |
| 2026-12-17 | Path bar drag and drop (V1). Crumbs reuse the items' pieces: `entry_drag` (so other apps get a file list), `folder_drop` and `spring_target`; the current crumb doesn't spring, being open already, and the Gallery's, My Computer's and the Trash's crumbs stay plain. Crumbs keep their own presses, so only the empty strip moves the window. With crumbs, dropping items on the folder they are in became an everyday case, so `drop_files` now does what the drop hint always said: into itself is refused with a notice, and onto the folder they are already in does nothing unless Ctrl copies or links. |
| 2026-12-20 | How rename starts (S21): `[behaviour] rename = inline|dialog` and `rename_select = stem|all`, inline and stem by default (today's behaviour, and Dolphin's and Finder's). Every one-item rename goes through `Shell::start_rename`, so the setting covers F2, Rename…, and the renames that follow New Folder with Selection and pasting a picture; an item whose name isn't plain text still gets the dialog whatever the setting. Several items keep the batch dialog in both modes: Explorer's numbering for F2 on many is a different feature. The dialog now reselects the renamed item, so F2 can continue on it as it does inline. |
| 2026-12-20 | Transfer details (V22). xx-ops reports `JobProgress::Entering { index, path, file }` for every entry the copy reaches, once each, so the count matches `Planning`'s and "items left" means what is inside the items; it is for showing only and can't fail a copy. The worker counts these, because the UI receives at most one progress event every 75 ms, and sends running totals (`Message::Walked`). The graph keeps the job's whole life in at most 120 bars: buckets start at 0.5 s and double when full, and each sample's bytes are spread over the time since the previous one (up to 1 s), so bars don't spike where a sample happens to land and a stall stays as empty bars. The card's progress is boxed, as the history made it most of the card. A job picked up again after a restart has no plan count, so it shows the items left at the top level. |
| 2026-12-20 | The view for new folders (S16). `[view] default_mode = "last"` keeps today's behaviour (folders with no view of their own take the last-used one); `list`, `icons`, `columns` or `gallery` fix it, with `default_icon_size`, `default_list_icon_size` and `default_columns`. Sizes are in pixels rather than the story's zoom levels, since a level number means nothing in a hand-edited file; a size that isn't a zoom level is refused. Only mode, zooms and columns are fixed: sorting, groups and widths still follow the last-used view, as the story asks for no more. The chosen view lives in config.toml and is copied into `ViewStore::new_folders` at startup and on every change, so the views file never holds it. Columns are set from View ▸ "Use as default for new folders" (Finder's "Use as Defaults") until S17 brings a column list to the pane. Because a fixed default would no longer be the view "Apply to all sub-folders" (S15) relied on, that now also records the view for the whole tree (`@below` lines in the views file): a folder with no view of its own takes the nearest one recorded above it, and Forget All Folders' Views clears these too. |
| 2026-12-20 | Columns for new folders (S17). The pane edits S16's `default_columns` rather than a set of its own, and only shows while a view for new folders is chosen, since "the view used last" carries its own columns. "In step with the header menu" is kept by construction: both take their columns from `Column::choosable` (the header's top level, Trash's own only in Trash) and `Column::MEDIA` (its submenu), and a drop in either follows `place_column` (a column dragged down lands after its target, dragged up before; a column not shown yet is added before its target). The chosen ones are listed in order with a grip to drag; the rest are ticked from wrapped rows, so the full set of 21 doesn't make a tall list. The header menu still changes only the folder in front, as before. |
| 2026-12-20 | Icon names (S18). `[view] icon_label_lines` defaults to 1, not the story's 2: one line is the design's tile, and every icon grid and the checks placed on it stay as they were. One line keeps its middle cut ("Annual…inal.pdf"); two to four wrap, centred, with GPUI's `line_clamp` and an end "…", on an 18 px line, so each line beyond the first adds 18 px to the tile (`Grid::new` takes the lines, and selection, scrolling and grouped views all go through it). The grid is worked out without an `App`, so the setting is a process-wide atomic set with the size units. Only the focused item expands when selected, so a multiple selection doesn't stack names on each other; the whole name is `deferred` so the next row doesn't paint over it, and it takes the clicks on it. |
| 2026-12-20 | Density (S31). `[appearance] density` is `comfortable` (each theme's own spacing, unchanged) or `compact`. It does not install mkit's Subcompact theme: Subcompact also changes the font, text sizes and corners, which belong to the theme and the font settings. Compact shortens xxplorer's own layout instead. List rows lose a fifth of their height (4 to 8 px), keeping 3 px above and below the icon, so the default theme's rows become Blackbird's at every zoom. Icon tiles lose 4 px of padding above and below, and sidebar rows lose 4 px. Blackbird is already dense and still gets tighter (26 → 22), so the setting has a visible effect in all three themes. The flag is process-wide, like `theme::dense()`, and is set on every theme refresh. |
| 2026-12-20 | Folder types (V21). A type is a preset, not a stored property: choosing one writes its view, columns and sort into the folder's own view and keeps its zoom, widths and grouping, so the folder can drift from the preset afterwards (the menu's check mark then clears). Music needed a Track column, so one was added (`lofty`'s track number, numeric sort). Pictures sort oldest first by Date taken, like a roll of film. Videos stay a list, because Length only shows in one. "If S16 allows" is a switch in S16's New folders row, `[view] match_contents`, off by default: 107 of the 139 e2e checks put media files in folders and assume today's views, and a view that changes without being asked could surprise people. It applies only where the folder opens in the view for new folders (`ViewStore::is_new`: no view of its own, no view for all folders, none applied from above), and is never saved. Changing anything in such a folder saves the matched view as its own. The rule is more than half of at least three files, with folders and sidecars (XMP, AAE, THM, CUE, rip logs, playlists, NFO) left out, so an album with its cover and a photo folder with its XMP edits are both recognised. It is decided once the listing finishes, so a matched folder switches view once, just after it opens. |
| 2026-12-21 | Preview pane settings (S19). `[preview] fields` lists the rows shown, of 19, in any order; they are always drawn in the pane's own order. Left out means all of them, and an empty list means none (the divider goes too). A detail row with no field of its own, such as an online-only file's "Contents", is always shown. `[preview] play_media` (on by default) is honoured where playback exists, which today is only the Mac's Quick Look through the system's view (MAC-Q2). Off, audio and video get our thumbnail and details instead. On Linux nothing plays until V6's GStreamer work, so Settings says so rather than hiding the switch. The width is state, not a setting: it is kept like the sidebar mode, in `~/.local/state/xxplorer/preview-width`, shared by every window, clamped to 220–720 design units and saved when a drag ends. The rows now fill the pane's width instead of stopping at 300. |
| 2026-12-21 | Thumbnail cache (S27). Settings ▸ Previews ▸ Cache measures the shared freedesktop folders and clears them; it has no setting of its own. Measuring starts the first time the row is drawn (the Previews tab or a search), not when Settings opens, so the pane opens at once and unit tests never read the real cache. Clearing deletes only the `.png` files directly in the four size folders and in each `fail/<program>` folder, and skips links and anything else, since Dolphin and GNOME share the folder (on the Mac it is xxplorer's own, `~/Library/Caches/xxplorer/thumbnails`). The cache Quick Look keeps for zooming in (`xxplorer/full`) is not a freedesktop folder and is left alone; it has its own size limit. After clearing, what was remembered about each item's thumbnail is forgotten, so the views make them again. The question asks inline, as "Forget All Folders' Views" does. |
| 2026-12-21 | Mounts a killed xxplorer left behind (XXPLORER-N4). At launch a background sweep looks only at mounts of type `fuse.xxplorer-sftp` or `fuse.xxplorer-xs` directly in `$XDG_RUNTIME_DIR/xxplorer/{sftp,xs}/host-*`. A mount is dead only if `lstat` says ENOTCONN, which is what the kernel answers once the serving process is gone; another running xxplorer's mounts answer, so several instances are safe. The check runs on its own thread with a 2 s limit, and a mount that doesn't answer is kept: slow is not dead, and a hung check must not hold up launch. Dead mounts are unmounted lazily with `fusermount3 -u -z` (as fuser does), then their empty folder is removed. Empty `host-*` folders are removed only after a minute, so a folder another instance has just made to mount on is never taken. `auto_unmount` was not used instead: fuser accepts it only with `allow_root` or `allow_other`, which for a user needs `user_allow_other` in `/etc/fuse.conf`, a system change. |
| 2026-12-21 | A share's details in Properties (N12). Only a share's own root gets the Server section, as in Finder's Get Info on a server; a folder inside one doesn't. Everything but the size comes from the mount table (the kernel's super-options hold `vers=` and `username=`; `sec=none` is shown as Guest) or the GVfs folder's name, so it never waits on the server; capacity is one `statvfs`, in the same background load as the rest of Properties. The address is rebuilt from its parts, never copied from the source, so no password can reach it or the clipboard. xxplorer's own SFTP and xs mounts take the address they were connected with. GVfs and the Mac don't report a protocol version, so none is shown rather than a guess. |
| 2026-12-21 | The server bar (N14). It shows at a share's root only, from the same lookup as N12, after the folder loads. Connect As… is offered only where xxplorer can mount the share again (GVfs, its own mounts, the Mac): not for kernel mounts from fstab, NFS (no user) or xs (keys). The share is unmounted when the sheet's Connect is pressed, not when it opens, so Cancel costs nothing; the unmount is waited for, because GVfs hands back an existing mount rather than signing in again. The new mount's address carries the name signed in as (never the password), since GVfs records the user from the address, not from its password prompt. A password GVfs remembered for that user is used before the sheet's, which is GVfs's rule; a different user has none. `gvfs_address` dropped GVfs's `port=` field, so a share on another port reconnected to 445: it keeps the port now. |
| 2026-12-21 | Thumbnails and a share that drops (N18). The harm wasn't one slow tile: a read on a share that stopped answering never came back, so the 16 lookup and 4 helper lanes filled with stuck reads and no folder got thumbnails until the server answered; the stuck reads also sat on the app's shared background threads. Now each request runs on a thread of its own and is counted in flight; when N9 says a share isn't responding, or it is unmounted, the requests on it are let go of (lanes freed at once, results ignored if they ever come), their helpers killed, and nothing new on it starts until a folder on it lists again. A helper is killed by the thread waiting for it, as our own unreaped child, so the kill can't reach a reused pid. Threads stuck in a `stat` on the share stay stuck until the kernel gives up; there is no way to cancel a syscall, but they no longer hold anything. `fuse.xxplorer-xs` joins the network types: xs folders were not treated as shares at all, so N9's watch never ran for them. |
| 2026-12-21 | Disk Usage on a share (N19). A share with no saved scan asks first, on a page in place of the map, rather than with a dialog: the tab is the question, and closing it is no. A share with a saved scan shows it without asking, as a local folder does; Rescan always scans, as it was asked for. 4 threads on a share: the scanner's 2 × CPUs (up to 32) is a local-disk number, and on SMB or SFTP more readers mostly queue at the server while loading it for others. Scans are kept by address, not path and device: a GVfs remount keeps its path but can change its device, and xxplorer's own mounts get a new `host-*` folder every time. A kept scan is moved to where the share is now (`Tree::reroot`), never trusted for deletes (§8 re-checks, as before). |
| 2026-12-21 | The network browser on Linux (N13) feeds the Mac's model (`nearby::Neighbourhood`) and sidebar rows rather than a `network://` view of its own: one list, one place, as Finder has it. Two differences from the Mac, both forced. Linux can't open a Bonjour service name as a host, so each service is resolved (Avahi's `ResolveService`) and a machine is listed only once it has an address. The address is its `.local` name where this machine can look that up (nss-mdns or systemd-resolved), which survives a new DHCP lease, else its IPv4 address; IPv6 link-local addresses need a zone an address can't carry. Avahi through its D-Bus API (`ServiceBrowserPrepare` then `Start`, so no announcement is missed between creating a browser and hearing it), not `avahi-browse`. WS-Discovery is our own small client (probe, then a metadata `Get` for the name) rather than `wsdd`, which few systems run as a client; the XML is searched by element name, not parsed in full. It probes every 30 s instead of listening for Hello/Bye, which would mean sharing UDP 3702 with any `wsdd` on the machine. Every wait is bounded and runs off the UI thread: a resolve or a name lookup per thread. A server that is slow to resolve shows up late, never holding others up. |
| 2026-12-21 | Reconnect at login on Linux (N15) shares the Mac's list (`login-servers`, MAC-N7) and its menu item, and starts from an XDG autostart entry running `xxplorer --connect-saved` rather than a systemd user unit: autostart is what Plasma's own settings show and the user can switch off, and it runs inside the graphical session where the Secret Service and GVfs are up. The entry is written with the last server's removal deleting it, so nothing runs at login for nobody. Failures go to one desktop notification, not a bar in the next window: at login there may be no window for a long while. Login servers keep the user the share was opened as, since the keyring holds passwords per user. A saved path under an unmounted share remounts on open rather than showing "missing": only the share's own folder is looked at to decide (GVfs answers from its mount table), and a path whose kind can't be known yet is treated as a folder, then a file once mounted is shown selected in its folder. |
| 2026-12-21 | Per-server options (N17) live in the favourite's own bookmark in `user-places.xbel`, in a `<metadata owner="https://xxplorer.dev">` block, not a file of xxplorer's: the spike (`spikes/places-metadata`) drove KIO's places model through add, edit, hide, move and remove, and the block came through each untouched, so a favourite and its options stay one thing that Dolphin can rename or reorder. Options for an address that isn't a favourite last for the run. Read only is enforced by xxplorer, not the mount: the write gate already used for GVfs NFS (`xx_core::shares`) asks the app which shares are kept read-only, from the path alone (GVfs folder names, or mount points looked up when the mounts or places change), since it is asked on every frame and every write. Other programs can still write there; the caption says "xxplorer changes nothing". The kernel-only options are stored and mapped to `mount.cifs`/`mount.nfs` options now but stay out of the dialog until N16's kernel client can use them: a choice that changes nothing would mislead. |
| 2026-12-21 | Kernel mounts (N16) go through `xxplorer-mount-helper`, a program in xx-sys's `kernel_mount` run by pkexec (polkit action `dev.xxplorer.mount-helper`, `auth_admin_keep` for active sessions; the owner can make it `yes`). It trusts only `PKEXEC_UID`. It accepts `cifs`/`smb3`/`nfs`/`nfs4`, a plain source, one folder name under `/run/media/$USER/net`, and N16's option list. It always adds `nosuid,nodev`, and the caller's `uid`/`gid` for CIFS. Every folder on the way must be root's and closed to others, so a link can't be swapped in. The password comes on stdin and reaches mount.cifs in a 0600 file in a root-only folder, removed after the mount. Unmount takes only a name and only unmounts a CIFS or NFS mount there. Kept in xx-sys (not a crate of its own) because the binary loads only libc; adding a workspace member would mean editing the root `Cargo.toml`, which has others' uncommitted work. Kernel SMB has no remembered password yet: it asks each time. |
| 2026-12-21 | The rest of the network shares section waits on the owner, each for its own reason. N16 (kernel mounts) is a root helper started through pkexec with a polkit action installed under `/usr/share`: how it is installed and what it allows without asking are the owner's to choose, and testing it needs root; N17's options already map to the helper's allowed `mount.cifs`/`mount.nfs` options. N9's automatic remount now passes end to end with a stand-in logind (`scripts/e2e/net-n9-wake.sh`) but only a real suspend can close it. N11 needs no code for GVfs SMB (gvfsd-smb tries the ticket cache before asking), and its loopback test needs a Samba AD DC, unprivileged only with the AUR-only cwrap libraries (`spikes/kerberos-loopback/RESULTS.md`). XXPLORER-N5's write operations change `xs/rs/xs-browse`, where an `xs-rs` → `xs` rename is under way uncommitted; it starts once that lands. |
| 2026-12-21 | Disk Usage from the low-space notice (DU-LINKS) scans the top of the folder's filesystem, found by climbing parents while xx-du's `same_fs` holds, not the sidebar's volume for it: a folder in a tmpfs or a ZFS dataset has no volume of its own there, and the sidebar would have led to Root. A ZFS dataset leads to its pool's top, since the pool's datasets share their free space. |
| 2026-12-21 | Several Extract dialogs (EXT-JOBS) stack in the window as modal overlays, offset so each title shows, rather than as separate windows as in Dolphin: the dialogs are mkit overlays, and only the top one takes input. A job's card holds its dialog, so closing one only hides it; it goes when the card is dismissed. |
| 2026-12-21 | The later formats (EXT-FMT) all go through 7-Zip, not `unsquashfs` for SquashFS and AppImage as plan-extract question 3 had it: 7-Zip reads both (finding an AppImage's image after its ELF part) and is already the fallback, while `unsquashfs` isn't installed. They are offered only with 7-Zip present, and `.exe`/`.AppImage` count as programs: Extract Here stays in Extract ▸, and a file 7-Zip types as a program (PE, ELF, Mach-O) is refused rather than unpacked into sections. |
| 2026-12-22 | Downloads (DL-02, DL-03): unfinished ones are paused after a restart rather than started, so opening xxplorer never uses the network by itself. The Mac key is ⇧⌘Y, since the Finder key map has ⌥⌘L for Go ▸ Downloads. Origin marks are written by xx-ops on the open file, not by xx-sys, so the file has its quarantine before it has its name. A folder on a network share falls back to Downloads until DL-04.5. |
| 2026-12-22 | Downloads (DL-03.8, DL-03.9): "Clear on quit" clears at the next start instead, so quitting never waits for it. Notices are sent only while xxplorer is behind other apps, as for its other jobs, not whenever the panel is closed. All running downloads count as one job in the Dock's mean progress. |
| 2026-12-22 | The Mac app builds in its own SQLite, as it does libarchive: rusqlite 0.41 calls `sqlite3_set_clientdata` (SQLite 3.44), which macOS 15's SQLite doesn't have, so the app linked only against newer systems. Linux keeps the system's. Found by the first run of the Mac CI job (MAC-T1), which runs on macOS 15. |
| 2026-12-22 | Replacing a file on a Mac's exFAT or HFS+ disk moves the old item aside first, as on shares: macOS has no atomic exchange there and answers ENOTSUP, not the EINVAL of Linux shares, so every overwrite on such a disk had failed. An interrupted one resumes or gives the old item back, as before. Found by the metadata comparison (MAC-T2). |
| 2026-12-22 | On a Mac, encoders start without a `pre_exec` hook, and the parent sets their priority. With a hook `spawn` reads a pipe to its end, which another encoder started at that moment could hold open, and that encoder's pause and cancel then did nothing until the other ended (10 of 2,400 starts here). Found by the Mac CI job. |
| 2026-12-22 | A symlink in an AES-encrypted zip counts as a password request: libarchive can't decrypt its target and called it an unsupported method. 7-Zip extracts such a zip once it has the password. |
| 2026-12-22 | SFTP folders on the Mac (MAC-N5): the folder's name holds the port of the server behind it, so a later xxplorer unmounts only those that nobody serves any more. Quitting waits up to 5 s for the unmount, forced if a program still has a file open, because a mount without its server hangs whoever looks at it. Reads that continue where the last one ended are made 1 MiB at a time and answer for 1 s, as attributes do: a seek before every read had thrown away the requests sent ahead. |
| 2026-12-22 | Mac bundles are signed with the keychain's "Apple Development" identity when there is one (MAC-P1), because macOS ties permissions to the signature and an ad hoc one changes with every build. That certificate carries the owner's email address, so a bundle for others needs `XX_SIGN_IDENTITY`. A missing or refused identity falls back to ad hoc and says so. |
| 2026-12-22 | On a Mac the places file is `Application Support/xxplorer/user-places.xbel` (MAC-P6): there is no Dolphin to share it with. The first start moves the old one and replaces nothing; if that fails, or the old one is a link, it is used where it is. An older xxplorer started afterwards begins a new list at the old place, which is then ignored. |
| 2026-12-22 | Copy to ▸ and Move to ▸ (V2) remember only the folders picked in them, not every paste or drop, so that the five stay useful. Building the menu never asks the disk, since a folder may be on a server that no longer answers; a folder that is gone is noticed when it is picked, said so, and forgotten, never made. "Copy to other pane" and "Move to other pane" are now the first entry of each. |
| 2026-12-22 | A tab that goes to another window (V5) takes its panes with it, rather than being opened again there, so a search, a loading folder or a disk usage scan goes on. A pane with a dialog open, or connecting to a server, is tied to its window: Merge all windows leaves that tab where it is, and moving it says why. Wayland tells an app neither where its windows are nor what is under the pointer outside them, so a tab dragged out there always gets a new window; Merge all windows brings it back. |
| 2026-12-22 | A ".." row above the items opens the folder above (the owner's request). It is in the list and icon views and in an empty folder; column view already shows the folder above, and Gallery is for pictures. It is drawn above the listing rather than put in it, so selecting, counting, sorting and file operations can't meet it, and it stays in place while the items scroll. It opens as folders do (one click or two, middle click for a tab, a drag held over it), takes drops, and Up from the first row reaches it. Trash, search results and `/` have none. The end-to-end scripts that click rows at fixed places expect them one row higher and are still to be adjusted on Linux. |
| 2026-12-23 | Connect via SFTP asks for the server, username and password apart (the owner's request). Both of the last may stay empty: an SSH key signs in. `user@server` typed or pasted into the server field fills the username. A typed password signs in once, is tried instead of the keys, so that a wrong one is reported, and is kept nowhere. |
| 2026-12-23 | "xs first, then SFTP" (the owner's request) means xs for copies and SFTP for the folder itself in Connect via SFTP: an xs browse session is read-only and needs FUSE, so it can't rename, delete or save, or run on a Mac. Once the folder is shown, a probe signs in with the system's `ssh` (keys only), starts the server's xs and checks that it sees the same folder; if that works, plain copies onto and off the folder run as xs transfers, and the server bar says "copies use xs". Moves, duplicates, names already taken and copies within the server stay with SFTP, and so does everything when a password was needed or either side has no xs. An xs copy that fails before anything arrives is done over SFTP. xs copies have no Undo. Connect to Server still tries `xs://` first on Linux for a host typed alone. |
| 2026-12-23 | Leaving the Convert dialog by Esc or a click outside it asks first when settings differ from the preset they came from, or a preset name is being typed (CV-301). The edit is measured against the form as the preset filled it, so a dialog that was only looked at closes at once. Cancel and Close do not ask: they are deliberate. |
| 2026-12-23 | The listing under load (MAC-T6). A listing waits up to 250 ms for its folder's watch: the watch is added on a thread of its own, and what changed between the reading and the watch was never heard of. A path the watcher names is looked up under the spelling its folder has: on a Mac "notes" still finds "Notes", so a file whose name changed only in case or accents was listed twice. A batch of changes is applied in one pass over the listing instead of one for each, and more than 200 at once don't glow. |
| 2026-12-23 | The Mac's end-to-end checks (MAC-T3) and screenshots (MAC-T4) use a socket inside the app, in builds with the `test-socket` feature only, instead of Accessibility and Screen Recording. Those permissions are given to whatever starts the check, bring the app to the front and take the person's keyboard; the socket needs none, so the same commands run in CI and while someone works. Keys still go in as AppKit events, through key equivalents, the menu bar and the input method. The process swaps `NSPasteboard.generalPasteboard` for one of its own, and runs on a disk image so that its Trash is not the person's. GPUI draws the pictures, so they lack the system's window buttons. |
| 2026-12-23 | The Mac's speed budgets (MAC-T5) are in §8.1. "Idle CPU ~0%" can't be met there while the window shows: GPUI runs a display link and asks 120 times a second whether anything needs drawing, about 1 % of a core. It stops when the window is hidden, minimised or covered, so the Mac has one budget for each case; fixing the first belongs in GPUI. Batches of a listing are now merged in place: a new buffer for each left about 300 MB of old ones with the Mac's allocator after a folder of 100,000. |
