# From xxplorer/plan.md at 462e4738: GPUI facts and the design specification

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

