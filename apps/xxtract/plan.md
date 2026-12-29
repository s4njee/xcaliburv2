# xxtract — plan

A desktop archive manager written in Rust on GPUI with the **mkit**
component kit, on top of the **xc** archive engine (`xc-core`). It is a sister app to
**xxplorer** (the owner's GPUI file manager) and shares its look (the Blackbird theme, here with a
red accent), its window chrome and its conventions.

> **For agents.** This file is the single source of truth for scope, architecture and order of
> work. It is written to be usable with no other context. Start with §0, then work the milestone
> marked current in §9. Each story in §8 says what to build, what to reuse, which engine calls it
> needs, and when it is done.


> **xcalibur (2026-12-09).** xxtract now lives in the xcalibur monorepo. `xc-core` and the xxplorer
> sources are sibling folders (`../../xc`, `../../xxplorer`), not fetched snapshots; `fetch-xc.sh` and
> `fetch-xxplorer.sh` are gone (xcalibur plan.md, MONO-3). The toolchain is pinned at the workspace root.

---

## 0. Quick start for any agent

| What | Where (repo root is `/home/sanjee/Projects/xxtract` on the owner's machine) |
|---|---|
| This plan | `plan.md` |
| UI design (source of truth for look) | `design/` — read `design/README.md` first (§3) |
| Design tokens | `design/theme/blackbird-red.css` (the red variant xxtract uses), `design/theme/blackbird-tokens.json` |
| Component metrics (buttons, chips, fields, progress bars) | `design/theme/bundle.css` |
| The engine (`xc-core`) | `../../xc/` in the xcalibur workspace (§2.3) |
| Engine contract docs | `../../xc/docs/jobs.md`, `events.md`, `errors.md`, `formats.md`, `adr/` |
| Engine roadmap (what is not built yet) | `../../xc/backlog.md`; this plan's §5 maps it to the UI |
| xxplorer (code to port: theme, CSD, widgets, list view, extract console, job UI) | `../../xxplorer/` in the xcalibur workspace |
| mkit (GPUI component kit) | `third_party/mkit/` after `scripts/fetch-mkit.sh`; specs in `registry/<component>/spec.md` |
| Port map (which xxplorer file becomes which xxtract file) | §2.5 |
| Engine dependency map (which design control needs which engine call) | §5 |
| Epics and user stories | §8 |
| Milestones | §9 |
| Open questions / decision log | §10 / §11 |

On the owner's machine the three sibling checkouts also exist at `~/Projects/xc`,
`~/Projects/xxplorer` and `~/Projects/xxplorer/third_party/mkit`. Prefer the `third_party/` copies
the scripts create so every agent sees the same pinned revisions.

Bootstrap on a fresh checkout (after XF-1 creates the scripts):

```bash
./scripts/fetch-mkit.sh   # optional; xc and xxplorer are sibling folders in xcalibur
```

```bash
cargo build --workspace && cargo test --workspace
```

Host: CachyOS (Arch), Linux 7.3, **KDE Plasma on Wayland**, Rust 1.98.0 (edition 2024).

### 0.1 Working agreement (applies to every story)

- Work the current milestone (§9). Ideas outside it go to §10, not into code.
- **Only `xt-ui` and `xxtract` may depend on GPUI/mkit.** `xt-core` stays headless and tested.
- **The engine decides, the GUI asks** (xc backlog rule). Never reimplement archive behaviour
  (formats, conflicts, path safety, limits) in xxtract. If the engine can't do something, the
  control is disabled with a reason (§4.6), and the gap is listed in §5.3.
- **Capability-driven UI.** Formats, levels, encryption, editing and volume options come from
  `xc_core::capabilities`, never from hard-coded lists.
- Never hard-code chrome colours: read the `Palette` global (§3.4).
- Exact (`=`) pins on the GPUI family; mkit, xc and xxplorer by git `rev`, matching the fetch
  scripts. Bump a pin in its own change.
- Don't fork mkit components; fix them upstream (xxplorer plan §2.1 explains the local `[patch]`).
- Code ported from xxplorer starts with a provenance line:
  `// Ported from xxplorer crates/xx-ui/src/csd.rs @ <rev>; keep in step.`
- Filenames are bytes (`OsStr`/`PathBuf`); never `to_str().unwrap()` a path.
- Passwords only ever travel as `xc_core::questions::Secret`; never log, `Debug`-print or put them
  in argv or env.
- Before claiming done: `cargo fmt --check`,
  `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`. For UI
  stories also compare a screenshot against the artboard (§7.3). Report what you ran and what you
  could not check.
- Record decisions in §11 with a date.

---

## 1. Product definition

### 1.1 Goal

Open any archive the engine can read, see what's inside instantly in a three-pane window, and
extract, create, test and convert archives with live progress, conflict and password prompts,
and cancellation — never blocking the UI and never trusting the archive. It should feel like
7-Zip File Manager / WinRAR on a modern Linux desktop, and look like xxplorer.

### 1.2 Users and entry points

- Double-click an archive in xxplorer/Dolphin → xxtract opens it in a tab.
- "Extract here", "Extract to…", "Compress…" from a file manager → xxtract runs the job with its
  progress dialog (no main window needed).
- Launch xxtract directly → empty window with recent archives; File › Open or drop an archive.

### 1.3 Non-goals (v1)

- A general file manager (that is xxplorer). xxtract browses *inside* archives only; the outside
  world is reached through the system file chooser, the Extract destination tree and drag and drop.
- Archive engine work. Engine changes are made in the xc repository under its backlog IDs.
- Mounting archives and remote (SFTP/SMB) archives. (The macOS and Windows ports are tracked in
  §11.)
- Creating self-extracting executables (an explicit xc non-goal; §10 Q3).

---

## 2. Technology decisions

### 2.1 Pins (same family as xxplorer)

```toml
[workspace.package]
edition = "2024"
rust-version = "1.92"

[workspace.dependencies]
# Named `gpui` because GPUI's `Action` derive generates `gpui::` paths.
gpui = { package = "gpui-pre", version = "=0.3.5" }
gpui_platform = { package = "gpui-pre-platform", version = "=0.3.5", features = ["wayland", "x11"] }
# Keep `rev` equal to MKIT_REV in scripts/fetch-mkit.sh (start at xxplorer's pin).
mkit = { git = "https://github.com/s4njee/mkit", rev = "7843ec5964d357328c94771c454a4423a7ebf85f", default-features = false }
# The xcalibur workspace's xc (MONO-3).
xc-core = { path = "../../../xc/crates/xc-core", default-features = false, features = ["libarchive", "rar-create"] }
```

`rust-toolchain.toml`: channel `1.98.0`, components `rustfmt`, `clippy` (as xxplorer).

Notes:
- xxplorer builds against a local, uncommitted `[patch]` of mkit (branch `xxplorer-local`
  stacking s4njee/mkit PRs #3–#8; see `~/Projects/xxplorer/.cargo/config.toml`). xxtract starts on
  the same rev and the same local patch if a component it uses needs those fixes. Re-pin both
  apps together when the PRs merge.
- xc's local checkout has unpushed work (API-6 questions, uncommitted on 2026-12-06). Pin
  `XC_REV` only to a commit that exists on `origin`; while developing against unreleased engine
  work use a local, gitignored `.cargo/config.toml`:

  ```toml
  [patch."https://github.com/s4njee/xc"]
  xc-core = { path = "../../../xc/crates/xc-core" }  # the xcalibur workspace's xc
  ```

### 2.2 How xxtract uses the engine

- **In process.** xt-core links `xc-core` and runs jobs through `xc_core::job::Engine` (xc ADR
  0001). When xc API-9 (out-of-process worker) lands, untrusted archives run in the worker; the
  `JobRunner` (XB-2) hides the difference.
- **Threads, not async** (xc ADR 0004). `Engine::start` returns a `JobHandle` whose job runs on
  an engine thread. The GUI drains `handle.events().try_recv()` once per frame on the foreground
  thread, calls `handle.answer(..)` / `handle.cancel()` from it, and calls the blocking
  `handle.wait()` from `cx.background_spawn`. No tokio.
- **Plain-data requests and results.** `Request`, `Event`, `Question`, `JobResult` serialize to
  JSON; xxtract persists its job history and "retry failed" from them.
- Contract docs to read before touching the bridge: `../../xc/docs/jobs.md`, `events.md`,
  `errors.md`, `crates/xc-core/src/questions.rs`.

### 2.3 Vendored sources (fetched, gitignored)

| Script | Clones | Pinned by |
|---|---|---|
| `scripts/fetch-mkit.sh` | `https://github.com/s4njee/mkit` → `third_party/mkit` | `MKIT_REV` = Cargo `rev` |

Copy xxplorer's `scripts/fetch-mkit.sh` and change names for the other two. `third_party/` is in
`.gitignore` and excluded from the workspace.

### 2.4 Sharing code with xxplorer

xxplorer's UI crate (`xx-ui`) is the whole app, not a library, so xxtract **ports** the pieces it
needs (with a provenance line, §0.1) instead of depending on it. Small headless helpers are
ported too (a `format_size` is not worth a dependency on `xx-core`). Two headless xxplorer crates
are worth depending on by git rev when their stories come up, because they are large and
desktop-specific:

- `xx-desktop` (shared-mime-info, icon themes, `.desktop` entries, "Open with", XDG dirs) — for
  Open/View member (XE-7) and file kind names/icons.
- `xx-sys` (KDE job view `jobview`, notifications, single-instance activation) — for background
  jobs (XE-6) and XD-2. Check its dependency weight first; if it pulls too much, port
  `jobview.rs`/`notifications.rs` instead and note it in §11.

A shared "Blackbird chrome" crate extracted from xxplorer is a possible later refactor (§10 Q8);
don't start it without the owner.

### 2.5 Port map (xxplorer → xxtract)

Paths are under `../../xxplorer/crates/`. "Port" = copy, adapt names and imports, keep
behaviour; "Model on" = read for the approach, write fresh.

| xxtract file | From xxplorer | How | Notes |
|---|---|---|---|
| `xt-ui/src/theme.rs` | `xx-ui/src/theme.rs` (`blackbird()`, `Palette`, `apply`, `scaled`) | Port, trim | Keep only Blackbird; accent red (§3.4). Drop metal light, content palette, desktop accent. |
| `xt-ui/src/scale.rs` | `xx-ui/src/scale.rs` | Port | UI scale (`px()` design units). |
| `xt-ui/src/csd.rs` | `xx-ui/src/csd.rs` | Port | Client-side decorations, resize edges, shadow inset. |
| `xt-ui/src/assets.rs` | `xx-ui/src/assets.rs` (`Assets`, `load_fonts`) | Port, trim | IBM Plex Sans 400/500/600 (+ `IBMPlex-LICENSE.txt`) from `xx-ui/assets/fonts/`; **add IBM Plex Mono 400/500** (OFL, IBM's repo). No Geist, no kind-icon sets. |
| `xt-ui/src/widgets.rs` | `xx-ui/src/widgets.rs` (`icon`, `icon_button`, `nav_button`, `window_control`, `section_label`, `sidebar_row`, `tip`, `inset_bar`, `top_bar`, `empty_state`) | Port | Restyle to the Blackbird component metrics (§3.5). |
| `xt-ui/src/list.rs` | `xx-ui/src/shell/list_view.rs`, `column_layout.rs`, `header_fit.rs` | Model on | `uniform_list`, `w_full()` rows, resizable columns, sortable header. |
| `xt-ui/src/tree.rs` | `xx-ui/src/shell/folder_tree.rs` | Model on | Keyboard model (Up/Down/Left/Right/Home/End), cursor vs open. Data comes from the archive, not the disk. |
| `xt-ui/src/dest_tree.rs` | `xx-ui/src/shell/folder_tree.rs` + `xx-core/src/folder_tree.rs` | Port model, restyle | The Extract dialog's local folder tree (lazy, listed off-thread). |
| `xt-ui/src/log.rs` | `xx-ui/src/extract/console.rs` | Port | Bounded line buffer, tags, `first_error`, `text()` for Copy. Restyle to the Progress log (§3.6.3). |
| `xt-ui/src/dialogs/progress.rs` | `xx-ui/src/extract/mod.rs` (`ExtractDialog`, `line_for`, `LogWriter`) | Model on | Same shape (drain per frame, Run in Background, Retry), new engine (xc events). |
| `xt-ui/src/jobs.rs` | `xx-ui/src/operations.rs` | Model on | Window-independent job list, background jobs, KDE job view, notifications. |
| `xt-ui/src/tabs.rs` | `xx-ui/src/workspace.rs` (tab strip) | Model on | Square tabs, accent line on top of the active one (Blackbird `dense`). |
| `xxtract/src/main.rs` | `xxplorer/src/main.rs`, `xx-ui/src/lib.rs` (`open_window`: `WindowDecorations::Client`, `app_id`) | Model on | Bootstrap, args, window options. |
| `xt-core/src/fmt.rs` | `xx-core/src/entry.rs` (`format_size`), `xx-core/src/dates.rs` | Port | Sizes as in the design ("24.3 MB", "3.1 GB"), dates `YYYY-MM-DD HH:MM`. |

Known GPUI facts from xxplorer plan §2.2 apply unchanged; the ones that bite here:
rows `w_full()` inside `uniform_list`; never set a hover style twice; `-> impl IntoElement + use<>`
on row builders; `request_animation_frame` only from render (use `cx.notify()` +
`cx.on_next_frame`); CSD must be requested (`WindowDecorations::Client`); outbound file drags use
`.on_drag(..).external_drag_payload(..)`; open files with `cx.open_url("file://…")` (carries an
activation token), not `open_with_system`.

---

## 3. Design specification

### 3.1 Sources

`design/` holds the canvas copy; `design/README.md` lists every file. **Inline styles are the
spec**; every number below is taken from them and resolved through
`design/theme/blackbird-red.css`. Where this section and a mockup disagree, the mockup wins and
this section gets fixed.

### 3.2 Global look

- Theme: Blackbird, red accent. Dark only in v1 (§10 Q6). Dense: 26 px rows, 12–13 px UI text,
  tabular numbers everywhere.
- Fonts: IBM Plex Sans (UI), IBM Plex Mono (paths, CRCs, hashes, sizes in the Archive field, log).
- Radii: chip 2, control 3, card 4, panel 6, native control 7, window 11.
- Focus ring: 2 px `--accent` outline on every focusable control.
- Icons: 16 px stroke icons (stroke 1.75, round caps), 20 px in the command toolbar, 13 px small.
  Path data lives in the mockups' inline `<svg>`; extract it into `assets/icons/*.svg`.

### 3.3 Window and layout (Main.dc.html)

The window has no server decorations; xxtract draws the frame (CSD, `--radius-native-window` 11,
`--shadow-window`, 1 px `--border-window`). Top to bottom:

1. **Title / location bar** — min 52 px, padding 8/12, gap 8, `--bg-toolbar`, bottom border.
   App mark (12×12, 2 px accent border, r2) + "xxtract" title; native icon buttons Back, Forward,
   Up (34×30, r7); **location breadcrumb** (flex 1 1 260 px, 30 px, `--bg-panel`, 1 px
   `--border-control`, r7, 13 px; segments = archive name › folder › current, current
   `aria-current`); **Find in archive** text field (⌕ glyph); window controls Minimize, Maximize,
   Close (28×26). The bar is the window drag area; double-click maximizes.
2. **Menu bar** — padding 2/8, gap 2, `--bg-toolbar`, bottom border, 12 px. Items File, Edit,
   View, Commands, Favorites, Tools, Help; 24 px tall, padding 0 9, r3, `--text-secondary`;
   hover `--bg-control` + `--text-primary`. Menu contents in §3.7.
3. **Archive tabs** — 30 px, `--bg-sidebar`, bottom border, padding 0 8, scrolls horizontally.
   Tab: 12 px, padding 0 14, min-width 210; active `--bg-app`, `--text-primary`, inset 2 px top
   line in `--accent`, ✕ close; trailing "+" (Open archive).
4. **Command toolbar** — buttons 64×50 (20 px icon over a label, gap 4, r4, `--text-secondary`;
   hover `--bg-control`; pressed/active `--accent-tint`), groups separated by 1×34 rules
   (`--border-default`, margin 0 6): *Add, Extract To, Extract Here, Test, View, Delete* |
   *Find, Info, Comment* | *Protect, Repair, Convert, SFX*; right-aligned native segmented
   control *Details / List / Thumbnails*.
5. **Body** — three panes, resizable (split panes; the mockup's flex-wrap becomes collapse rules
   below 1000 px: hide Details first, then the tree):
   - **Folder pane** (default 220 px, 180–360, `--bg-sidebar`, right border, padding 12/8/16):
     section "In this archive" = folder tree (rows 26 px, gap 6, 12.5 px, indent 16 px per level
     from 8 px, 2 px left border; current row `--accent` border + `--accent-tint` fill +
     `--text-primary`; trailing item count in `--text-dim`). Section "Recent archives"
     (`Blackbird.SidebarItem`, trailing size). Section "Favorites" (SidebarItem with a colour
     swatch). Bottom: dashed drop hint "Drop files here to add them to this archive"
     (1 px dashed `--border-strong`, r4, 11 px `--text-dim`).
   - **File list** (flex, `--bg-app`): header 28 px `--bg-chrome`; grid columns
     `18 | minmax(200,1fr) | 84 | 84 | 52 | 126 | 36 | 78 | 92` px, gap 10, padding 0 14:
     🔒 (encrypted), Name ▲, Size, Packed, Ratio, Modified, Attr, CRC32, Method. Rows 26 px,
     1 px `--border-row` bottom, striped `--bg-row-alt`; selected row `rgba(239,68,68,0.13)` +
     inset 3 px `--accent` left bar + `--text-primary`; damaged entry name and CRC in `#efa595`.
     Files show an extension badge (30×15, r2, `--bg-track`, mono 8.5 px `--text-dim`), folders a
     folder icon.
   - **Details panel** (default 280 px, 240–420, `--bg-panel`, left border, padding 16, gap 14):
     48×56 file badge, name, kind; chips (AES-256 accent, volume e.g. "in part1", "CRC error"
     error); "Compression — N% of original" with a thin stopped progress bar; key/value list
     (Size, Packed, Modified, CRC32, Method, Path); buttons **Extract…** (primary), **Open**,
     **Copy path** (ghost); section **Archive** (Format, Volumes, Dictionary, Recovery, Comment).
6. **Status bar** — min 28 px, padding 4/14, gap 14, `--bg-toolbar`, top border, 11.5 px:
   selection text ("1 of 12 selected · 24.0 MB"), format chips (RAR5, Solid, AES-256 accent,
   Recovery 3% cyan, 3 volumes), right-aligned totals ("340 items · 3.1 GB → 2.8 GB (90%)").

Empty window (no archive open): tab strip shows only "+"; body shows an empty state with
"Open archive…" and the Recent archives list.

### 3.4 Tokens → Rust

Build `theme::blackbird_red()` the way xxplorer builds `blackbird()`: start from
`mkit::core::theme::SHADCN_DARK`, override `colors`, radii, then derive a `Palette` global with
the extra tokens mkit lacks. Map **every** variable in `blackbird-red.css`:

| CSS token | Value | Rust |
|---|---|---|
| `--bg-app` | #101214 | `theme.colors.background`, `Palette.bg_app` |
| `--bg-sidebar` | #16191c | `theme.colors.surface`, `Palette.bg_sidebar` |
| `--bg-elevated` | #1a1e22 | `theme.colors.elevated_surface` |
| `--bg-canvas`, `--bg-panel`, `--bg-chrome`, `--bg-toolbar`, `--bg-row-alt` | #0b0c0d, #0e1012, #15181b, #131619, #121417 | `Palette` fields |
| `--bg-control`, `--bg-control-active`, `--bg-control-selected`, `--bg-track`, `--bg-track-dim` | #1b1f23, #1f2429, #3a3f45, #1e2226, #191c20 | `Palette` fields |
| `--border-*` (strong, default, control, subtle, row, row-dim, window) | #33383e … #2e3237 | `Palette` fields; `default` → `theme.colors.border` |
| `--text-primary/body/secondary/muted/dim/faint/fainter/ghost` | #e8eaed … #5d6369 | `Palette` fields; `primary` → `colors.text`, `dim` → `colors.text_muted` |
| `--accent` | #ef4444 | `colors.accent`, `colors.focus` |
| `--accent-tint` | rgba(239,68,68,.10) | `Palette.accent_tint`; selected rows use .13 |
| `--accent-text` | #f9a8a8 | `Palette.accent_text` (**accent-coloured text**) |
| `--on-accent` | #0b0c0d | `colors.accent_text` in mkit (text *on* the accent). Mind the name clash with the row above. |
| `--rate-up*`, `--label-apps*` | cyan, purple | `Palette.cyan*`, `Palette.purple*` (chips, favourites) |
| `--progress-active/complete`, `--status-error/warn`, `--state-disabled` | #2f9dff, #3fb950, #e0705a, #c9a86a, #4b5158 | `colors.success/danger/warning/disabled` + `Palette` |
| `--h-row` 30, `--h-row-compact` 26, `--h-header` 28, `--h-control` 24, `--h-native-toolbar` 52 | | `Palette`/consts in `theme.rs` |

A unit test checks 4.5:1 contrast of every text token on every surface it is drawn on (xxplorer
has the same test for Blackbird; port it).

### 3.5 Blackbird components → GPUI

Use the mkit component when, themed by §3.4, it matches `design/theme/bundle.css` within 1 px;
otherwise write a thin wrapper in `xt-ui/src/bb/` that composes GPUI elements (never a fork of
mkit).

| Blackbird | Metrics (bundle.css) | GPUI |
|---|---|---|
| `Button` default/primary/danger/ghost, sm/lg | 24 px (lg 28), padding 0 9 (lg 0 14), r3, 12 px; primary = accent fill, `--on-accent` 600 | mkit `button` (feature `button`) or `bb::button` |
| `IconButton`, native | 28×26 r3 transparent / native 34×30 r7 `--bg-control` | `widgets::icon_button`, `nav_button`, `window_control` |
| `SegmentedControl`, native | 1 px `--border-control`, r3, 12 px, pressed `--bg-control-active`; native: padding 2, r7, 24 px segments r5 | mkit `segmented-control` |
| `ProgressBar` (thin; active/complete/stopped/error; label) | 12 px (thin 4), r2, `--bg-track`; fills `--progress-*` | mkit `progress` or `bb::progress` |
| `StatusDot` | 8 px dot: downloading/seeding/stopped/error/warn | `bb::status_dot` |
| `LabelChip` tones default/accent/error/warn/cyan/skip | r2, 10–11 px | `bb::chip` |
| `SidebarItem` (count, swatch) | 26 px row | `widgets::sidebar_row` |
| `Checkbox` | 13 px box, accent check | mkit `checkbox` |
| `TextField` (label, glyph, mono, password) | 28 px, `--bg-panel`, `--border-control` | mkit `text-field` |
| `StatCard` (label, value, sub, tone) | card r4, `--bg-chrome` | `bb::stat_card` |
| native `<select>` | 28 px | mkit `select` |
| radio group | 13 px accent radios | mkit `radio-group` |
| `<textarea>` | | mkit `text-area` |
| menus | `--shadow-menu`, `--bg-elevated` | mkit `menu-bar`, `dropdown-menu`, `context-menu` |

mkit features to enable in `xt-ui`: `button`, `checkbox`, `select`, `segmented-control`,
`text-field`, `text-area`, `progress`, `dialog`, `tabs`, `menu-bar`, `dropdown-menu`,
`context-menu`, `tooltip`, `key-hint`, `radio-group`, `split-pane`, `inline-alert`, `toast`.

### 3.6 Dialogs

All dialogs are **in-window modals** (mkit `dialog` with a scrim), sized as their artboards,
centred, with the shared frame (§11 2026-12-06): window radius 11, header 42 px (`--bg-toolbar`,
padding 0 8 0 14, gap 10, 10×10 accent mark or StatusDot, 13–14 px title, `--text-dim`
subtitle, ✕), optional tab strip 34 px (`--bg-sidebar`, tabs with 2 px accent underline), body
padding 18/20, footer 56 px (`--bg-chrome`, top border, padding 0 16, gap 8, primary action
last). Esc = Cancel/Close, Enter = primary.

#### 3.6.1 Add to archive (AddToArchive.dc.html, 880×720)
Subtitle "2 folders, 1,206 files · 18.4 GB". Tabs:
- **General** — Archive path field (mono) + Browse…; Format segmented (7z, zip, tar.zst, tar.xz,
  tar.gz, wim — *from capabilities*); Compression level segmented (Store, Fastest, Fast, Normal,
  Maximum, Ultra); selects Method, Dictionary, Word size, Solid block, CPU threads, Split into
  volumes, Update mode, Paths; Options checkboxes (Test after compressing, Store symlinks as
  links, Store owner and permissions, Keep created/accessed times, Compress files open in other
  apps, Create SFX, Move originals to Trash); Memory card (to compress / to extract, thin bar);
  Estimate card ("≈ 15.1 GB · about 3 min").
- **Advanced** — Recovery (PAR2 checkbox, Redundancy), Filters (Exclude, Store without
  compressing), Archive (time to newest file, lock, volume naming), Running (Priority, When done).
- **Encryption** — Password, Confirm, strength bar + "Strong · passwords match", Show password,
  Method (AES-256), Encrypt file names, Save password to keyring, explanatory note.
- **Comment** — textarea, Load from file…, Clear.
Footer: Profile select + "Save as profile…" (ghost), Cancel, **Create archive**.

#### 3.6.2 Extract to… (Extract.dc.html, 880×660)
Title `Extract "<archive>"`, subtitle "RAR5 · 3 volumes · 340 items · 3.1 GB". Two columns:
- **Destination** — path field (mono) + Browse…; folder tree (rows with caret, name, "new" chip
  for the folder that will be created, free space for roots); "+ New folder"; Recent select;
  "Root · 337 GB free / needs 3.1 GB" with a thin bar.
- **Options** — Extract: All N items / Selected (n) segmented; Paths radios (Keep folder paths,
  Flatten, Absolute); If a file exists radios (Ask me, Replace, Replace if newer, Skip, Keep both,
  Rename existing); Options checkboxes (Put in a folder named after the archive, Drop a duplicate
  top folder, Keep broken files, Restore permissions and timestamps) + Delete archive afterwards
  select; encrypted notice with Password field.
Footer: "Open the folder when done", "→ <destination>" (mono), Cancel, **Extract**.

#### 3.6.3 Progress (Progress.dc.html, 720×580)
StatusDot + "Extracting “<archive>”" ("Paused — …" when paused), Minimize-to-tray button.
"to <destination>"; "1.9 GB of 3.1 GB" + rate; overall bar with % label; "Volume 2 of 3" +
thin bar + part name; 4-cell stats grid (Elapsed, Remaining, Items 214 / 340, Problems 1 · 2
warnings); "Now <path>" (mono) + Show/Hide log; **log** (`--bg-canvas`, mono 11.5/18, tags
`info ok error warn vol skip …` with coloured tags, sizes right-aligned). Footer: Priority select,
"Close when done", Background, Pause/Resume, **Cancel** (danger).

#### 3.6.4 Archive info (Info.dc.html, 820×640)
Tabs Summary / Test results (with "1 error" chip) / Checksums.
- **Summary** — 4 StatCards (Items, Unpacked with exact bytes, Packed, Ratio); Format list (Type,
  Method, Dictionary, Solid, Encryption, Recovery record, Locked, Self-extracting, Created on);
  Volumes (StatusDot present/missing, name, size); Comment.
- **Test results** — "339 of 340 items OK · 1 damaged", tested time and duration, Repair archive…,
  thin pass bar, table Result (chip) / File / Size / Detail, Show only problems, Copy report,
  Test again.
- **Checksums** — scope segmented (Archive file / Selected item / Every item); CRC32, SHA-256,
  BLAKE3 with Copy; "Compare with" field (paste a hash or drop a .sha256 file).

#### 3.6.5 Password (Password.dc.html, 520×360)
Lock icon, "<archive> is encrypted with AES-256. Enter its password to …"; Password field;
error alert (StatusDot error, "That password didn't work. Check Caps Lock and try again.");
Show password; Try it on other archives in this batch; Save to keyring. Footer: Saved
passwords… (ghost), Cancel, **Unlock**.

#### 3.6.6 Replace file? (Overwrite.dc.html, 640×420, `alertdialog`)
StatusDot warn, "conflict 1 of 14". Two cards: In the folder / From the archive (badge, size,
modified, path or a cyan "same date, different size" chip, "· larger"). "Do this for the other
13 conflicts". Buttons Replace (primary), Skip, Keep both, Replace if newer, Stop extracting
(danger). Note: "Keep both saves the new one as IMG_4471 (1).CR3".

### 3.7 Menus and keys

Menus are not drawn in the mockup; these contents follow 7-Zip/WinRAR and map 1:1 to actions.

| Menu | Items (shortcut) |
|---|---|
| File | Open archive… (Ctrl+O), Open recent ›, Close tab (Ctrl+W), New archive… (Ctrl+N), Properties / Info (Alt+Enter), Quit (Ctrl+Q) |
| Edit | Select all (Ctrl+A), Select none, Invert selection, Copy path (Ctrl+Shift+C), Find in archive (Ctrl+F) |
| View | Details (Ctrl+1), List (Ctrl+2), Thumbnails (Ctrl+3), Folder pane (F9), Details panel (F11), Sort by ›, Refresh (F5) |
| Commands | Add (Alt+A), Extract to… (Alt+E), Extract here (Alt+W), Test (Alt+T), View (F3), Open (Enter), Delete (Del), Comment, Protect, Repair, Convert, SFX |
| Favorites | Add current folder to favorites, Manage favorites…, (favorites list) |
| Tools | Benchmark (later), Settings… (Ctrl+,) |
| Help | Keyboard shortcuts (F1), About xxtract |

List keys: arrows, Home/End, PgUp/PgDn, Shift/Ctrl extend, Enter opens a folder or the file,
Backspace / Alt+Up goes up, Alt+Left/Right back/forward, type-ahead select by name.

---

## 4. Architecture

### 4.1 Workspace

```
xxtract/
  Cargo.toml  rust-toolchain.toml  rustfmt.toml  plan.md  AGENTS.md  CLAUDE.md (→ AGENTS.md)
  design/                     design reference (§3)
  assets/                     icons/*.svg, fonts, dev.xxtract.Xxtract.desktop, .svg app icon, metainfo
  scripts/fetch-{mkit,xc,xxplorer}.sh   install-local.sh   e2e/
  third_party/                fetched sources (gitignored)
  crates/
    xt-core/   headless: engine bridge, archive model, tree, sort/filter, selection, formatting,
               settings, recents, favorites, profiles, job history. Depends on xc-core. No GPUI.
    xt-ui/     GPUI views: window, chrome, panes, dialogs, theme, widgets. Depends on xt-core,
               gpui, mkit.
    xxtract/   binary: args, single instance, bootstrap.
```

Dependency direction: `xxtract → xt-ui → xt-core → xc-core`.

### 4.2 Threading

- Foreground thread owns all UI state (`Entity<T>` per window, tab, pane, dialog).
- Engine jobs run on engine threads (xc). The UI never calls a blocking engine function; it
  only calls `Engine::start`, `try_recv`, `answer`, `cancel`.
- Local filesystem work done by xxtract itself (destination tree listing, `statvfs`, hashing the
  archive file, temp dirs) runs on `cx.background_spawn`.
- One worker per job relays xc events, independently of foreground presentation. One
  `cx.spawn` loop per window applies bounded batches and notifies at most once per frame.

### 4.3 Core types (xt-core)

```text
JobRunner          start(Request) -> JobId; per frame: drain(JobId) -> Vec<JobUpdate>;
                   answer(JobId, QuestionId, Answer); cancel(JobId); results via channel.
                   Wraps xc Engine/JobHandle; a FakeEngine implements the same trait for tests
                   (questions and password flows the real engine doesn't emit yet).
JobView            folded state for a progress UI: phase, Meter (percent, rate, eta, live ratio),
                   current entry, entries done/total, problems, log lines, pending question.
ArchiveSession     one open archive with xc's ArchiveIndex, tree, info and support. The tab owns
                   view state (current dir, history, selection, sort, filter).
ArchiveIndex       xc BRW-2/3 index and tree are authoritative. xt-core computes display snapshots
                   off-thread and never resolves archive paths or duplicate versions itself.
EntryRow           display model with Option fields: name, kind, size, packed, ratio, modified,
                   attr, crc, method, encrypted, volume, damaged. None renders as "—".
Caps               snapshot of xc capabilities::all() + of_archive(); answers "is X available and
                   if not, why" for §4.6.
Settings, Recents, Favorites, Profiles   TOML in $XDG_CONFIG_HOME/xxtract and $XDG_STATE_HOME/xxtract.
```

Interim code that stands in for a missing engine feature lives behind a trait in xt-core and is
named for the xc story that replaces it (e.g. `// interim until xc BRW-3`), so it is easy to
delete.

### 4.4 State and persistence

| Data | File |
|---|---|
| Settings (view, pane sizes, columns, defaults for dialogs) | `$XDG_CONFIG_HOME/xxtract/settings.toml` |
| Favorites, profiles | `$XDG_CONFIG_HOME/xxtract/{favorites,profiles}.toml` |
| Recent archives, recent destinations | `$XDG_STATE_HOME/xxtract/recent.toml` |
| Job history (requests + results JSON) | `$XDG_STATE_HOME/xxtract/jobs/` |
| Temp extractions for View/Open/drag | `$XDG_RUNTIME_DIR/xxtract/<pid>/`, removed on exit and stale ones at start |

### 4.5 Security posture

Every archive is untrusted. Extraction always goes through the engine (confinement, limits). The
GUI never constructs an output path from a member name itself except through engine results.
Temp files are `0700` directories. Passwords are `Secret`, held only for the batch and dropped
after; keyring storage only on explicit opt-in.

### 4.6 Unavailable controls

A control whose engine capability is missing is **shown disabled with a tooltip naming why**
("Needs encrypted-archive support in xc (ENC-1)", "rar not installed"), using `Caps`. Never hide
a designed control silently, never fake its effect. Exception: controls the owner decides to drop
(§10).

---

## 5. Engine dependency map

### 5.1 xc status at M2 start (local snapshot `2f71a40`, 2026-12-06)

| xc story | What it gives the GUI | Status |
|---|---|---|
| FND-1..3 | Embeddable `xc-core`, no terminal output | ✅ done |
| API-1 Jobs, API-2 Send, API-3 cancel, API-4 events, API-5 typed errors, API-7 results, API-8 capabilities | The whole job loop | ✅ done |
| API-6 Questions (conflict, password, confirmation; `OnConflict`, `Scope`, `Secret`) | Overwrite / password dialogs | ✅ available on the local snapshot; real password prompts still require ENC-1 |
| BRW-1 rich entry metadata (packed, method, CRC, encrypted, mtime…) | List columns, details panel | ✅ engine metadata available by format |
| BRW-2 index + random access, BRW-3 tree model | Fast browsing of huge archives | ✅ engine index, cache and directory tree available |
| BRW-4 read one member, temp extract | View/Open, drag-out, thumbnails | ✅ engine reads and temporary member copies available |
| BRW-5 archive info | Info Summary, status chips | ✅ engine archive info available |
| BRW-6 name encodings, BRW-7 cheap probe, BRW-8 nested archives | Advanced browse behavior | Available in the sibling checkout at `dcabd39`, outside the current application pin |
| EXT-1 selection, EXT-2 plan, EXT-3 transactional, EXT-4 limits, EXT-5 conflict policies, EXT-6 smart extract-here, EXT-7 desktop metadata profile | Extract dialog options | ⛔ partly usable now: `Extract.members` and `conflicts: OnConflict` exist |
| CRT-1 create from mappings + options, CRT-2 presets, CRT-3 threads, CRT-4 edit, CRT-5 convert (streaming), CRT-7 estimate | Add dialog, Delete, drop-to-add, Convert | ⛔ basic `Create`/`Convert` work now |
| VER-1 test (per entry), VER-2 verify after create, VER-3 salvage, VER-4 checksums | Test, Info tabs | 🟡 `Test` works, per-entry detail limited |
| ENC-1 read encrypted, ENC-2 create encrypted, ENC-3 secret rules | Password, Encryption tab | ⛔ |
| FMT-1 split/multi-volume, FMT-2 ISO/deb/rpm…, FMT-3 codecs, FMT-4 SFX read | Volumes, more formats | ⛔ |
| API-9 worker | Process isolation | ✅ engine worker available (xxtract integration remains separate) |

Re-check this table against `../../xc/backlog.md` and `git log` at the start of every
milestone, and update it.

M3 recheck on 2026-12-06: the sibling history through `dcabd39` adds BRW-6–8 but not the
outstanding CRT, VER, ENC, or FMT stories above. Keep the current app pin for M3's basic
Create, Test and Convert. The pinned engine's Test request covers a whole archive and does not
accept a selection. Selected test scope stays disabled until xc supports it.

M4 recheck on 2026-12-06: the sibling checkout is still at `dcabd39`. The desktop and
polish stories can proceed on `2f71a40`; the remaining engine gaps stay staged.

The in-tree xc now supplies EXT-1. Extract To uses its selected-member request and can
restore a hard link whose target is outside the selection. The EXT-1 re-root option keeps
the directory structure below each selected root. Flatten still requires engine support.

### 5.2 Design control → engine call

Legend: ✅ works on today's engine · 🟡 interim in xt-core until the xc story lands ·
⛔ disabled until the xc story lands · 🚫 no engine story exists (§5.3).

| Design element | Engine call | State |
|---|---|---|
| Open archive, format chip | `Request::Open` → `Opened { format, seekable, support }` | ✅ |
| Folder tree, file list, counts, totals | `ArchiveIndex::tree()` and `ArchiveIndex::info()` | ✅ uses the engine's BRW-1–5 index and metadata |
| Columns Packed, Ratio, CRC32, Method, 🔒, Modified, Attr | BRW-1 | ✅ known values; render "—" when absent |
| Details panel facts | BRW-1, BRW-5 | ✅ known values; render "—" when absent |
| Status chips Solid, AES, Recovery, volumes | BRW-5, FMT-1 | 🟡 show only facts supplied by xc |
| Find in archive | xc index and xt-core filtering | ✅ |
| Extract To / Extract Here / Extract… | `Request::Extract { destination, members, strip_components, keep_going, conflicts }` | ✅ |
| Extract: Selected (n) | `Request::ExtractSelected` with raw member paths | ✅ |
| Paths: Keep | default | ✅ |
| Paths: Flatten | Engine support for discarding each member's directory path | ⛔ |
| Paths: Absolute | — | 🚫 conflicts with confinement (§10 Q4) |
| If exists: Ask / Replace / Replace if newer / Skip / Keep both | `OnConflict` + API-6 | ✅ API available; UI wiring in M2 |
| If exists: Rename existing | — | 🚫 |
| Put in a folder named after the archive | xt-core destination naming | ✅ (EXT-6 later replaces with smart naming) |
| Drop a duplicate top folder | EXT-6 | ⛔ (or `strip_components: 1` when the listing proves a single root — 🟡) |
| Keep broken files | VER-3 | ⛔ |
| Restore permissions and timestamps | EXT-7 profiles | ⛔ (engine default today) |
| Delete archive afterwards | GUI: move to Trash (freedesktop trash spec) | ✅ |
| Needs N GB / free | listing sum + `statvfs`; EXT-2 later | 🟡 |
| Overwrite dialog | API-6 `QuestionKind::Conflict` → `Answer::Conflict { resolution, scope }` | ✅ API available; total conflict count still needs EXT-2 |
| Password dialog / inline password | API-6 `QuestionKind::Password`, ENC-1 | ✅ prompts during Test and Extract, with a separate browser prompt for encrypted headers |
| Progress: bytes, %, rate, ETA, phase, now-file | `Event::{Totals, Phase, EntryStarted, Bytes, EntryFinished}`, `progress::Meter` | ✅ |
| Progress: Items x / N | `EntryFinished.entries_done`; N from listing (Totals.entries not filled yet) | 🟡 |
| Progress: volume bar | FMT-1 | ⛔ hidden when single-volume |
| Progress: Problems, log | `Event::Warning`, `EntryFinished { outcome: Failed }`, `JobResult.failed/skipped/warnings` | ✅ |
| Pause / Resume | — | 🚫 |
| Priority | — | 🚫 |
| Cancel | `JobHandle::cancel` | ✅ |
| Background, Close when done, Minimize to tray | GUI | ✅ |
| Add: create new archive | `Request::Create { archive, sources, format, level, overwrite }` | ✅ |
| Add: Format list | `capabilities::all()` where `create.is_available()` | ✅ (wim absent → not shown) |
| Add: Compression level | `Support.levels` mapped by xt-core (§8 XC-2); CRT-2 later | 🟡 |
| Add: Method, Dictionary, Word size, Solid block, CPU threads | CRT-1, CRT-3 | ⛔ |
| Add: Split into volumes | FMT-1 | ✅ new ZIP and 7z sets through the job API |
| Add: Update mode, add to existing archive, drop-to-add, Delete | CRT-4 | ⛔ |
| Add: Paths (relative/full/absolute/none) | CRT-1 mappings | ⛔ (today: relative to each source's parent) |
| Add: Test after compressing | VER-2 (interim: chain a `Test` job) | 🟡 |
| Add: symlinks, owner/permissions, times | engine defaults; `Support` metadata | ⛔ as options |
| Add: Move originals to Trash | GUI after a passing test | 🟡 only offered with Test after compressing |
| Add: Exclude, store-without-compressing | CRT-1 | ⛔ |
| Add: Encryption tab | `CreateEncoding::encrypt_with_password`, `Engine::start_with_password` | ✅ AES ZIP and 7z with encrypted headers when advertised by the engine |
| Add: Comment tab, Comment command | BRW-5 read, write — | 🚫 write |
| Add: Memory / Estimate | CRT-7 | ⛔ |
| Add: Recovery (PAR2), lock archive, volume naming | — | 🚫 |
| Add: SFX | xc non-goal | 🚫 |
| Test | `Request::Test` → `Tested { entries }` + failures | ✅ |
| Info › Test results table | VER-1 per entry | 🟡 failures only until VER-1 |
| Info › Checksums › Archive file | xt-core hashes the file (crc32fast, sha2, blake3) | ✅ |
| Info › Checksums › Selected / Every item | VER-4 | ⛔ |
| Repair / Protect | — | 🚫 |
| Convert | `Request::Convert { archive, output, format, level, overwrite }` | ✅ (extracts to temp internally until CRT-5) |
| View / Open member | BRW-4 (interim: temp extract of one member + `open_url`) | 🟡 |
| Drag out of the list | BRW-4 + EXT-1, bounded staging from the open index | ✅ |
| Thumbnails view | BRW-4 | ⛔ (or 🟡 with temp extract, capped size) |
| Volumes list in Info | FMT-1 | ⛔ |
| Recent archives / Favorites | GUI | ✅ |

### 5.3 Engine gaps with no xc story yet

To raise in the xc backlog (owner's call; do not implement in xxtract): pause/resume of a job;
job priority (nice/ioprio of the job thread); "rename existing" conflict resolution; archive
comment writing; recovery records / repair (RAR recovery, PAR2); archive locking; volume naming
style; lossless progress observation for interactive jobs; WIM format;
per-format method/dictionary/word-size options (partly CRT-1); member mtime in
`job::Member` (small; may fold into BRW-1).

---

## 6. Quality bars

### 6.1 Performance (release build, owner's machine)

- Never block the foreground thread more than 8 ms (no engine call, no file I/O on it).
- Window to first paint < 300 ms; an archive tab shows its first rows as soon as `List` returns
  (interim) — target after BRW-2: first screen < 100 ms for a 100k-entry ZIP.
- List view scrolls at display rate with 100k rows (`uniform_list`; xxplorer spike measured
  144 Hz).
- Progress UI updates at most once per frame; the log keeps the last 10,000 lines, full log to
  `$XDG_STATE_HOME/xxtract/jobs/<id>.log`.
- Cancel reflects in the UI within 250 ms (engine guarantee).

### 6.2 Accessibility

Every interactive element is keyboard reachable with a visible 2 px accent focus ring and has a
role and label (`.role()`, `.aria_label()`; gpui-pre 0.3.5 has AccessKit). Dialogs trap focus and
restore it on close. Colour is never the only signal (damaged rows also get the "CRC error" chip;
log tags are words). Text contrast 4.5:1 (test in §3.4).

### 6.3 Robustness

Malformed archives, unreadable files, a full disk, a missing `rar` helper, a deleted archive
while open, and cancellation at every phase each end in a clear, specific message from the
engine's `ErrorKind` (table in XB-4) and leave the UI usable.

---

## 7. Testing

### 7.1 Headless (xt-core)

Unit tests for tree building (implicit dirs, `./` and duplicate names, unsafe names flagged),
sorting (natural sort), filtering, formatting, level mapping, capability gating, settings
round-trip. Integration tests run real xc jobs on fixtures generated in `tempfile` dirs (create
with xc, then open/list/extract/test/convert). `FakeEngine` scripts event and question sequences
for flows the engine can't produce yet (passwords, many conflicts, volumes).

### 7.2 UI (xt-ui)

GPUI `test-support` tests (`gpui = { features = ["test-support"] }` in dev-deps, as xxplorer):
dialogs open/close, keyboard navigation, actions dispatch the right `Request`, disabled states
follow `Caps`, a question shows the right dialog and the answer reaches `JobRunner`.

### 7.3 Visual check against the design

For UI stories: run the app (`cargo run -p xxtract -- <fixture>`), screenshot with
`spectacle -b -n -a -o /tmp/shot.png` on KWin, open the matching artboard in a browser with
`design/theme/*.css`, and compare sizes, colours and spacing. Note differences in the story's
PR/commit. (mkit's headless inspector only renders on macOS; on Linux screenshots are the
evidence.)

### 7.4 Fixtures

`tests/fixtures/README.md` lists how each fixture is generated; prefer generating at test time
with xc. Binary fixtures (RAR, encrypted ZIP/7z, multi-volume) may be borrowed from
`../../xc` test data — reference, don't copy, when possible.

---

## 8. Epics and user stories

Story format: **ID — title** · milestone · size (S ≤ 2 days, M ≤ 1 week, L > 1 week) ·
depends on. Then the story, what to reuse, the engine calls, and **Done when** (acceptance
criteria). A story is done only when its criteria hold and §0.1's checks pass.

### Epic XF — Foundations

**XF-1 — Repository and workspace** · M0 · S · —
As a developer, I want a buildable workspace laid out as §4.1 so every later story has a home.
- `git init`; `Cargo.toml` with §2.1 pins and workspace lints (copy xxplorer's
  `[workspace.lints]`); `rust-toolchain.toml`; `rustfmt.toml`; `.gitignore` (`target/`,
  `third_party/`, `.cargo/config.toml`); `AGENTS.md` = §0.1 condensed, `CLAUDE.md` → `@AGENTS.md`.
- `scripts/fetch-{mkit,xc,xxplorer}.sh` (§2.3).
- Crates `xt-core`, `xt-ui`, `xxtract` with placeholder `lib.rs`/`main.rs`.
- CI (`.github/workflows/ci.yml`): fetch scripts, fmt, clippy `-D warnings`, test. System deps:
  `libarchive-dev`, `pkg-config`, GPUI's Wayland/X11/xkbcommon/fontconfig deps (copy
  xxplorer's CI).
**Done when:** a clean clone + fetch scripts + `cargo build --workspace` succeeds; CI is green;
`cargo tree -p xt-core` shows no gpui.

**XF-2 — Blackbird-red theme and palette** · M0 · M · XF-1
As a user, I want xxtract to look like xxplorer in Blackbird with a red accent.
- Port `theme.rs` (§2.5) and build `blackbird_red()` + `Palette` with every token of §3.4.
- Port the contrast test; add a test that every CSS variable in `design/theme/blackbird-red.css`
  has a `Palette`/theme field with the same value (parse the CSS in the test).
**Done when:** both tests pass; `cx.global::<Palette>()` is installed at startup; no colour
literal exists outside `theme.rs` (`grep -rn 'rgb(0x' crates/xt-ui/src | grep -v theme.rs` is
empty).

**XF-3 — Fonts, icons and assets** · M0 · S · XF-1
- Port `assets.rs`; bundle IBM Plex Sans 400/500/600 (from xxplorer) and IBM Plex Mono 400/500
  (download from IBM's plex repo, OFL; add license).
- Extract every inline SVG from `design/*.dc.html` into `assets/icons/<name>.svg` (16 px viewBox,
  stroke via `currentColor`); name them by meaning (`add`, `extract-to`, `extract-here`, `test`,
  `view`, `delete`, `find`, `info`, `comment`, `protect`, `repair`, `convert`, `sfx`, `folder`,
  `lock`, `chevron-*`, …). Port xxplorer's "every icon is valid SVG" test.
- App icon (`assets/icons/dev.xxtract.Xxtract.svg`): placeholder derived from the mockup's
  accent-square mark until the owner supplies one.
**Done when:** fonts render in a test window; icon test passes; each toolbar command has an icon.

**XF-4 — Window, CSD and app bootstrap** · M0 · M · XF-2, XF-3
As a user, I want a native-feeling window with the design's own title bar and controls.
- `xxtract/src/main.rs`: tracing, `Application`, `Assets`, fonts, theme, open one window with
  `WindowDecorations::Client`, `app_id = "dev.xxtract.Xxtract"`, min size 760×520, default
  1360×900.
- Port `csd.rs`; the title/location bar is the drag area; Minimize/Maximize/Close work;
  double-click toggles maximize; resizing works from every edge; tiled/maximized windows drop
  rounding and shadow.
- Args: `xxtract [ARCHIVE…]` opens each as a tab (XW-3); `--extract-here FILE…`,
  `--extract-to FILE…`, `--compress PATH…` run headless-window flows (XD-1).
**Done when:** the empty window matches Main.dc.html's frame, title bar and empty body on KWin
Wayland at scale 1.0 and 1.5 (screenshot, §7.3); no server title bar appears.

**XF-5 — Widgets and Blackbird components** · M0 · M · XF-2
Port `widgets.rs`; add `bb::{button, chip, status_dot, stat_card, progress}` where mkit can't
match (§3.5). Build a hidden `--gallery` window showing each component in every state next to
the values from `bundle.css`.
**Done when:** the gallery matches `bundle.css` metrics within 1 px (screenshot); every component
has a role and label; focus rings show on Tab.

### Epic XB — Engine bridge (xt-core)

**XB-1 — Engine dependency and capability snapshot** · M0 · S · XF-1
- Depend on `xc-core` (§2.1). `Caps::load()` wraps `capabilities::all()` and
  `capabilities::of_archive(path)`; `Caps::why_not(feature) -> Option<String>` produces the
  tooltip text of §4.6 (helper missing, not in this build, not implemented, needs xc story X).
**Done when:** tests cover each `Availability` variant and a build without `rar` on PATH reports
RAR creation unavailable with the helper reason.

**XB-2 — JobRunner and JobView** · M0 · M · XB-1
As the UI, I want to start, observe, answer and cancel engine jobs without blocking.
- `JobRunner` trait + `XcRunner` (wraps `Engine`, `JobHandle`) + `FakeRunner` (scripted events,
  questions, results). `drain(id)` returns events since the last call; `wait` runs on a
  background executor and delivers the `JobResult`.
- `JobView` folds events with `progress::Meter` (percent, rate, eta, live ratio), current entry,
  entries done, problems, bounded log lines (tags ok/error/warn/skip/info/vol), pending
  `Question`.
- Model on xxplorer `extract/mod.rs::line_for` for event → log line.
**Done when:** tests run a real create → list → extract → test chain through `XcRunner` and
assert the final `JobView`; `FakeRunner` drives a question round-trip; cancel of a large create
yields `Status::Cancelled` and a JobView in "cancelled" state within 250 ms.

**XB-3 — Archive session and listing index (interim)** · M1 · M · XB-2
- `ArchiveSession::open(path)` uses the engine's BRW-1/2/3 index and tree, and BRW-5 info.
  The app adapts the results to `EntryRow` and keeps archive identities as engine IDs.
  Implicit directories, normalization, duplicate versions, unsafe names and per-directory
  counts come from xc. The interim `Open` → `List` tree is no longer needed.
**Done when:** tests on generated archives with missing directory entries, `./` prefixes,
duplicates and unsafe names give the expected tree; a 100k-entry archive builds the index in
< 1 s after listing (measure, record in §11).

**XB-4 — Errors and messages** · M1 · S · XB-2
Map every `xc_core::ErrorKind` (`../../xc/docs/errors.md`) to a user title, body and
suggested action (e.g. `HelperMissing` → "Install rar to create RAR archives"; `WrongPassword` →
password dialog retry; `NoSpace` → free space message; `Conflict`; `UnsupportedFormat`;
`Corrupt`; `Cancelled`). One table in `xt-core/src/messages.rs`, keyed by `code()`.
**Done when:** a test fails if a new `ErrorKind` has no entry; every message names the archive or
path involved.

**XB-5 — Formatting and sorting** · M1 · S · —
Port `format_size`/dates (§2.5); natural sort; ratio "93%"; attributes from `mode` ("D", "A",
"R"…, document the mapping); counts "1,206".
**Done when:** unit tests match every sample string in `design/Main.dc.html` that comes from
known values.

### Epic XW — Archive window shell

**XW-1 — Layout skeleton** · M1 · M · XF-4, XF-5
Build the six regions of §3.3 with real sizes, the three resizable panes (persisted widths,
collapse rules below 1000 px) and View › Folder pane / Details panel toggles.
**Done when:** a screenshot with static data overlays Main.dc.html within 2 px for every region
border at 1360×900.

**XW-2 — Title / location bar** · M1 · M · XW-1, XB-3
Back/Forward/Up with per-tab history; breadcrumb (archive › … › current, clickable segments,
overflow collapses the middle into "…"); Find in archive field (Ctrl+F) filtering the current
folder, Enter to search the whole archive (results as a flat list with paths).
**Done when:** history and Up behave like a file manager; search over 100k entries returns in
< 100 ms (filter in background if slower).

**XW-3 — Archive tabs** · M1 · M · XW-1, XB-3
Tab per open archive (model on xxplorer `workspace.rs` tab strip; Blackbird square tabs with the
red top line); ✕ and Ctrl+W close; middle-click closes; "+" and Ctrl+O open the portal file
chooser (`cx.prompt_for_paths`) filtered to readable formats from `Caps`; opening an archive that
is already open focuses its tab; Ctrl+Tab / Ctrl+PgUp/PgDn switch; drag to reorder.
**Done when:** GPUI tests for open/close/focus/reorder; the strip scrolls with many tabs.

**XW-4 — Menu bar** · M1 · M · XW-1
mkit `menu-bar` + `dropdown-menu` with §3.7 contents, each item an `Action` with its key binding;
disabled items follow `Caps` and selection; Alt opens menus with mnemonics.
**Done when:** every menu item dispatches its action or shows why it is disabled (tooltip); key
bindings work without the menu open.

**XW-5 — Command toolbar** · M1 · S · XW-4
The 13 commands of §3.3 (same actions as the menu), separators, view segmented control
(Details/List/Thumbnails, Ctrl+1/2/3), tooltips with shortcuts (mkit `tooltip` + `key-hint`).
**Done when:** screenshot matches the toolbar; commands with 🚫/⛔ state in §5.2 are disabled
with the reason.

**XW-6 — Status bar** · M1 · S · XW-1, XB-3
Selection summary, archive chips (only facts the engine knows), totals "N items · unpacked →
packed (ratio)" (packed from the archive file size until BRW-5).
**Done when:** values update on selection change and match XB-5 formatting.

### Epic XR — Browsing

**XR-1 — Folder tree** · M1 · M · XB-3, XW-1
"In this archive" tree from `ArchiveIndex` with counts, expand/collapse, current folder synced
with the list and breadcrumb, keyboard per xxplorer `folder_tree.rs`.
**Done when:** GPUI keyboard tests pass; a 10k-directory archive expands without jank.

**XR-2 — File list (Details view)** · M1 · L · XB-3, XB-5, XW-1
`uniform_list` with §3.3 columns (resizable, reorderable later, hide/show via header context
menu), sort by any column (folders first), multi-select (click, Shift, Ctrl, Ctrl+A, rubber band
optional), type-ahead, Enter/double-click opens a folder or the file (XE-7), context menu
(Open, View, Extract to…, Extract here, Test, Copy path, Delete, Properties). Rows render
`EntryRow`; unknown fields "—"; damaged entries (from the last test) styled per §3.3.
**Done when:** 100k rows scroll at display rate (record fps); selection and sort tests pass;
screenshot matches the list area.

**XR-3 — Details panel** · M1 · M · XR-2
§3.3 details for the focused entry (or a multi-selection summary: "N items · size"); Archive
section from what the engine knows; Extract… (opens XE-1 with the selection), Open (XE-7), Copy
path (archive-internal path to clipboard).
**Done when:** each field shows the known value or "—"; buttons dispatch the right actions.

**XR-4 — List and Thumbnails views** · M4 · M · XR-2, XE-7
List view (compact multi-column names) and Thumbnails (tiles; images decoded from a capped temp
extract or BRW-4 reads; generic badge otherwise; decode off-thread, LRU cache — model on xxplorer
`image_lru.rs`).
**Done when:** views switch with Ctrl+1/2/3 and remember per archive; thumbnails never block
scrolling; extracts > 32 MB per image are skipped.

**XR-5 — Recent archives and Favorites** · M1 · S · XW-1
Recent archives (last 20, with size, missing ones greyed and removable) and Favorites (folders,
colour swatch) in the folder pane; Favorites menu add/manage; clicking a recent opens it; a
favorite opens the file chooser there and is a quick destination in Extract (§10 Q5).
**Done when:** persisted per §4.4; tests for add/remove/order.

**XR-6 — Open from anywhere** · M1 · S · XW-3
Drop an archive file onto the window opens it (drop onto an open archive's list is XC-5 instead);
CLI args; reopen tabs from last session (setting, default off).
**Done when:** each path opens the right tab; dropping a non-archive shows a clear message.

### Epic XE — Extraction

**XE-1 — Extract to… dialog** · M2 · L · XB-2, XB-3, XF-5
§3.6.2. Destination field + Browse (portal folder chooser), local folder tree (port xxplorer
folder tree model; lazy listing off-thread; roots: Home, mounts from `/proc/self/mountinfo` with
free space via `statvfs`), "new" chip for the folder to be created, New folder, Recent
destinations; needs vs free with a warning when short; All/Selected; Paths and If-exists radios
mapped to `Extract { strip_components, conflicts }` (states per §5.2); options per §5.2;
password field when the archive reports encryption (⛔ until ENC-1). Remembers last choices.
**Done when:** each enabled option produces the expected `Request` (unit test on the mapping);
disabled ones show their reason; screenshot matches; extraction of a fixture with each policy
writes the expected files.

**XE-2 — Extract here** · M2 · S · XE-1
Destination = archive's folder; "folder named after the archive" unless the listing shows a
single top-level folder (interim smart rule until EXT-6; name collision → " (2)"); runs with
the default conflict policy (Ask).
**Done when:** single-root, multi-root, single-file and empty archives each land as specified
(tests).

**XE-3 — Progress dialog** · M2 · L · XB-2
§3.6.3 driven by `JobView`: phase headline, bars, stats grid, now-file, collapsible log (port
xxplorer `console.rs` buffer; tags coloured with status tokens), Problems count, Background,
Close when done, Cancel (danger, confirms if > 5 s in), Pause/Priority disabled (§5.3). On
finish: summary state (Done / Partial with "Retry failed" using `JobResult::retry` / Failed with
XB-4 message / Cancelled); "Open folder" when done if chosen. Also used for Create, Test and
Convert with matching labels.
**Done when:** a FakeRunner script covering every event type renders correctly (GPUI test); a
real 1 GB extract updates smoothly with < 8 ms frames; full log written to the job log file.

**XE-4 — Replace file? dialog** · M2 · M · XE-3, xc API-6
§3.6.6 from `QuestionKind::Conflict` (`existing`/`incoming` `FileState`, `keep_both_name`);
buttons → `Answer::Conflict { resolution, scope }`; "Do this for the other conflicts" → `Scope::Job`
(count shown only when known, EXT-2); "Stop extracting" → `Resolution::Cancel`; size/date
comparison text ("· larger", "same date, different size"). Questions queue if several arrive.
**Done when:** FakeRunner tests for every resolution and scope; with API-6 merged, a real
extraction over an existing tree asks and obeys.

**XE-5 — Password dialog** · M2 · M · XE-3, xc API-6 (real use needs ENC-1)
§3.6.5 from `QuestionKind::Password` (`attempt` > 1 shows the error); Show password; "Try it on
other archives in this batch" keeps the `Secret` for the batch only; "Save to keyring" via the
Secret Service API (crate `oo7`, owner to confirm) keyed by archive path + size + mtime; saved
passwords are offered first automatically. Never logs or displays a stored password.
**Done when:** FakeRunner tests for first try, wrong, right, skip, cancel; a test scans logs,
job history and JobView for a known password and finds none.

**XE-6 — Background jobs** · M2 · M · XE-3
Background hides the dialog and moves the job to a jobs indicator in the status bar (click to
reopen); KDE job view entry with progress and cancel (port/depend on xxplorer `xx-sys::jobview`;
model on `operations.rs`); desktop notification on finish (with "Show in folder"); multiple
concurrent jobs; quitting with running jobs asks.
**Done when:** two jobs run at once with independent dialogs; KWin shows the job in Plasma's
notification area; cancel from Plasma cancels the job.

**XE-7 — Open and View a member** · M2 · M · XB-2
Open/Enter/double-click on a file and View (F3): extract that member (interim
`Extract { members: [path] }`, `conflicts: Replace`) into the run dir (§4.4), then
`cx.open_url(file://…)`; folders navigate instead. Progress inline for > 1 s; cancellable.
Replace with xc BRW-4 when it lands.
**Done when:** opening a text file and an image launches the default app; temp files are removed
on exit and stale dirs at next start (test).

**XE-8 — Drag out** · M3 · M · XE-7
Dragging a selection out of the list to a file manager: extract the selection to the run dir at
drag start (cap 512 MB / 1,000 entries; above that, show "Use Extract to…" and cancel the drag)
then offer `ExternalDragPayload::Files`. Verify into xxplorer and Dolphin.
**Done when:** a manual run drops files into Dolphin and xxplorer; caps enforced.

### Epic XC — Creating, editing and converting

**XC-1 — Add to archive dialog: General** · M3 · L · XB-1, XB-2, XF-5
§3.6.1 General tab: sources summary (count/size scanned off-thread), archive path + Browse
(save chooser), Format from `Caps` (suffix updates the path), Level segmented (XC-2), options per
§5.2 states, Create archive → `Request::Create`; existing target → ask (Overwrite yes/no) →
`overwrite`. Opens from Commands › Add (sources from a chooser), from `--compress` (XD-1) and
from drag of files onto an empty window.
**Done when:** each enabled format creates a valid archive listed back by xc (test); disabled
controls show reasons; screenshot matches.

**XC-2 — Compression level mapping** · M3 · S · XB-1
Map Store/Fastest/Fast/Normal/Maximum/Ultra to each format's `Support.levels` (document the
table in code; Store disabled where `levels` lacks 0; Normal = the format's default). Replace with
xc CRT-2 presets when they land.
**Done when:** a test asserts every mapped level is inside `Support.levels` for every format.

**XC-3 — Add dialog: Advanced, Encryption, Comment tabs and profiles** · M3 · M · XC-1
Build the three tabs and the profile select per design with §5.2 states (most ⛔/🚫 today).
Profiles (named sets of dialog values) save/load from `profiles.toml`; ship "Default", "Fast zip
for sharing", "Max 7z". Password strength meter (zxcvbn-style estimate) ready for ENC-2.
**Done when:** tab layouts match; profiles round-trip; nothing disabled can be submitted.

**XC-4 — Test after compressing and Move originals to Trash** · M3 · S · XC-1
Chain a `Test` job after `Create`; only if it passes, offer/perform moving sources to the Trash
(freedesktop trash spec; port from xxplorer `xx-ops/src/trash.rs` or depend). Replace the chain
with VER-2 when it lands.
**Done when:** a fault-injected bad archive (truncate after create in a test) stops before any
source is trashed.

**XC-5 — Edit an open archive (add, delete, rename, drop-to-add)** · M5 · L · xc CRT-4
Drop files onto the list or the folder pane's drop zone to add them under the current folder;
Delete removes selected members (confirm); F2 renames. All via the engine's edit request; the
listing refreshes after. Until CRT-4 the drop zone and Delete are disabled with the reason.
**Done when:** with CRT-4 available, each operation round-trips on each editable format and a
cancelled edit leaves the original unchanged.

**XC-6 — Convert** · M3 · M · XB-2, XE-3
Commands › Convert: small dialog (target format from `Caps`, level, output path) →
`Request::Convert`; warns about metadata the target can't keep (`JobResult.limitations`) in the
summary. Opens the result in a new tab on success (optional).
**Done when:** zip ↔ 7z ↔ tar.zst conversions of a fixture list back identically (names, sizes).

### Epic XI — Integrity and information

**XI-1 — Test archive** · M3 · M · XE-3
Commands › Test (Alt+T) runs `Request::Test` on the whole archive or the selection; progress via
XE-3; result stored in the session (damaged entries marked in the list, "CRC error" chip in
details) and shown in Info › Test results.
**Done when:** a corrupted fixture marks the right member (as far as the engine attributes it);
a clean one shows "All N items OK".

**XI-2 — Archive info: Summary** · M3 · M · XB-3
§3.6.4 Summary from `Opened` + listing totals + archive file size (packed); Format rows the engine
doesn't know show "—" (BRW-5 fills them later); Volumes and Comment hidden when unknown.
**Done when:** values match a fixture's known numbers; Alt+Enter opens it.

**XI-3 — Archive info: Test results** · M3 · S · XI-1
Table of results (per-entry where VER-1 provides it, failures + summary otherwise), Show only
problems, Copy report (plain text), Test again; Repair disabled (§5.3).
**Done when:** report text matches the table; filter works.

**XI-4 — Archive info: Checksums** · M3 · S · XI-2
Archive file scope: CRC32, SHA-256, BLAKE3 computed off-thread with progress for large files;
Copy buttons; Compare field accepts a pasted hash or a dropped `.sha256`/`.b3` file and shows
match/mismatch. Item scopes disabled until VER-4.
**Done when:** values match `crc32`, `sha256sum`, `b3sum` on a fixture.

### Epic XD — Desktop integration and packaging

**XD-1 — File-manager actions** · M4 · M · XE-1, XE-2, XC-1
`xxtract --extract-here FILE…`, `--extract-to FILE…`, `--compress PATH…` show only the
relevant dialog + progress in a small window (no main window) and exit when done. KDE service
menu `.desktop` (Extract here / Extract to… / Compress…) and a Dolphin/xxplorer "Open with
xxtract". Several archives → one batch (password reuse per XE-5).
**Done when:** each action works from Dolphin's context menu on KWin; batch of three archives
runs sequentially with one progress dialog per archive.

**XD-2 — Single instance** · M4 · M · XW-3
A second launch hands its args to the running instance (D-Bus activation on
`dev.xxtract.Xxtract`; model on xxplorer `xx-sys/src/activation.rs`) which opens tabs and raises
its window with the activation token.
**Done when:** opening three archives from Dolphin yields one window with three tabs.

**XD-3 — Desktop entry, MIME associations, install** · M4 · S · XD-1
`assets/dev.xxtract.Xxtract.desktop` with `MimeType=` built from formats the engine reads
(application/zip, x-7z-compressed, vnd.rar, x-tar, x-compressed-tar, x-bzip-compressed-tar,
x-xz-compressed-tar, x-zstd-compressed-tar, gzip, x-bzip2, x-xz, zstd…), metainfo, icon;
`scripts/install-local.sh` (user install to `~/.local`, optional `--default` to set it as the
archive handler in `mimeapps.list` — ask the owner before running with `--default`).
**Done when:** after install, xdg-open on a .7z opens xxtract.

**XD-4 — Settings** · M4 · S · XW-4
Settings dialog (Tools › Settings): default view, columns, default conflict policy, default
extract options, "open folder when done", reopen tabs on start, temp size caps, keyring use.
**Done when:** each setting persists and takes effect without restart.

**XD-5 — xxplorer hand-off** · M5 · S · XD-3 · *cross-repo; owner's go-ahead first*
In xxplorer, an "Open in xxtract" item for archives (and optionally route xxplorer's archive
double-click to xxtract when installed). Done in the xxplorer repository under its plan.
**Done when:** the owner approves and the xxplorer change lands there.

### Epic XQ — Quality

**XQ-1 — Accessibility pass** · M4 · M · all UI epics
Roles, labels, focus order, focus traps in dialogs, keyboard-only walkthrough of every story,
high-contrast check of status colours.
**Done when:** a written walkthrough (in §11) covers every dialog by keyboard only.

**XQ-2 — Performance budgets** · M4 · S · XR-2, XE-3
Measure §6.1 budgets (100k-entry ZIP list, 1 GB extract progress frames, search) and record the
numbers in §11; fix regressions.
**Done when:** all budgets met or an owner-approved exception is recorded.

**XQ-3 — Failure paths** · M4 · M · XE-*, XC-*
Exercise §6.3: missing archive, unreadable file, disk full (small tmpfs), missing `rar`,
cancellation in every phase, archive deleted while open, malformed fixtures from xc's test data.
**Done when:** each shows the XB-4 message and the app stays usable (GPUI/integration tests where
possible, manual notes otherwise).

**XQ-4 — Swap interim code for engine features** · ongoing · — · xc BRW-1..5, EXT-*, CRT-*, VER-*, ENC-*, FMT-1, API-9
Each time an xc story lands: bump `XC_REV`, delete the matching `// interim until xc …` code,
enable the controls §5.2 marks ⛔ for it, update §5.1/§5.2, and add tests.
**Done when:** (per engine story) no interim code remains for it and its controls work.

---

## 9. Milestones

Current: **M4 — Desktop and polish**.

M0 passed local build, test and KWin checks. The owner deferred hosted CI on 2026-12-06.
Keep the public Git pin and hosted clean-clone check open without holding M1.
Use the committed sibling xc snapshot bootstrapped by `scripts/fetch-xc.sh`.
M1 passed local browse, native KWin, and artboard gates. Evidence and staged
dependencies are tracked in `docs/m1-verification.md`.
M2 passed its functional exit criteria and the 1 GB extraction case. The
8 ms ceiling across repeat runs remains open under M4's performance gate.
Real password prompts remain pending xc ENC-1. See `docs/m2-verification.md`.
M3 passed local creation, Test, Info, conversion, and drag-out acceptance.
See `docs/m3-verification.md`.
M4 progress and acceptance evidence are tracked in `docs/m4-verification.md`.
Windows is part of M4 desktop integration. Its acceptance covers a native launch, opening an
archive from Explorer, and creating, testing, and extracting archives on a Windows volume.
The [Windows shipping backlog](backlog-windows.md) proposes release criteria for Explorer
actions, interoperability with 7-Zip, and installation beyond that initial port.

| Milestone | Stories | Exit criteria |
|---|---|---|
| **M0 — Foundation** (1 week) | XF-1..5, XB-1, XB-2 | Empty window on KWin matches the frame; JobRunner tests green; CI green. |
| **M1 — Browse** (2 weeks) | XB-3..5, XW-1..6, XR-1..3, XR-5, XR-6 | Open any xc-readable archive in tabs, browse, search, sort, select; screenshot matches Main.dc.html (with "—" where the engine lacks data). |
| **M2 — Extract** (2 weeks) | XE-1..7 | Extract to/here with progress, conflicts (API-6), background jobs, open member; password dialog ready against FakeRunner. |
| **M3 — Create, test, info, convert** (2 weeks) | XC-1..4, XC-6, XI-1..4, XE-8 | Create archives in every writable format, test, convert, Info dialog. |
| **M4 — Desktop and polish** (2 weeks) | XR-4, XD-1..4, XQ-1..3 | Daily-driver for archives from Dolphin/xxplorer; budgets met; a11y walkthrough done. |
| **M5 — Engine catch-up** (ongoing) | XC-5, XD-5, XQ-4 | Follows xc delivery slices 4–5: encryption, volumes, editing, rich metadata. |

Slices that can run in parallel within a milestone: theme/assets (XF-2/3) vs bridge (XB-1/2);
tree (XR-1) vs list (XR-2) vs details (XR-3) once XB-3 exists; dialogs XE-4/XE-5 vs XE-1.

---

## 10. Open questions (owner to decide; defaults in **bold** apply until then)

1. **Dialogs in-window vs separate windows.** Default: **in-window modals**; the progress dialog
   can go to the background. Separate windows would match the canvas frames more literally but
   Wayland can't place them reliably.
2. **Controls with no engine plan (§5.3: Pause, Priority, Rename existing, Comment write,
   Recovery/PAR2, Repair, Protect, Lock, WIM).** Default: **shown disabled with a reason**.
   Alternative: drop them from v1 UI.
3. **SFX** is an xc non-goal. Default: **toolbar button disabled with "not supported"**; propose
   removing it from the design.
4. **"Absolute paths" on extract** contradicts xc's confinement. Default: **disabled**; propose
   removing it.
5. **Favorites** semantics (folders vs archives; remote `mars:/srv/backups`). Default:
   **local folders**, used as quick destinations and file-chooser start points; remote only if
   mounted (GVFS/FUSE path).
6. **Light theme.** Default: **dark only** in v1.
7. **Keyring crate** for "Save to keyring". Default: **`oo7`** (Secret Service, pure Rust).
8. **Shared chrome crate** with xxplorer (theme, CSD, widgets) instead of ports. Default:
   **port now**, revisit after M2.
9. **App icon.** Default: placeholder from the mockup mark.

---

## 11. Decision log

| Date | Decision |
|---|---|
| 2026-12-06 | Plan created from the design canvas (copied to `design/`), xc at `5491de8` (+ uncommitted API-6), xxplorer at `c53afb2`. |
| 2026-12-06 | Engine linked in process via `xc_core::job` (xc ADR 0001/0004); out-of-process worker when xc API-9 lands. |
| 2026-12-06 | UI chrome is ported from xxplorer with provenance lines, not depended on (xx-ui is an app, not a library). |
| 2026-12-06 | Designed controls the engine can't serve yet are disabled with a reason, never hidden or faked (§4.6). |
| 2026-12-06 | Interim stand-ins for missing engine features live in xt-core behind traits, tagged `interim until xc <ID>`. |
| 2026-12-06 | M0 development uses a detached local xc snapshot at `e176e70` (includes API-6). GitHub's xc main at `26f21d0` has no xc-core crate, so keep the temporary path dependency and defer the public Git pin and hosted CI gate. Do not change the sibling checkout. |
| 2026-12-06 | Keep GPUI's CSD inset fixed across maximize and restore. Its Wayland backend already excludes tiled edges from that inset. Changing it while maximized made a restored window grow by 20 px on each axis on KWin. |
| 2026-12-06 | Owner deferred hosted CI. Start M1 on the detached sibling xc snapshot `2f71a40`, including BRW-1 through BRW-5. Use the engine's index and directory tree directly and preserve the hosted CI and upstream pin as deferred work. |
| 2026-12-06 | M1 release benchmark on a 100k-entry TAR with 10k directories: xc tree build after listing 22–26 ms, whole-archive search 5.3–5.5 ms. A 100k-entry ZIP native PageDown run submitted ~54 buffers/s on a virtual 60 Hz output. Physical display-rate verification remains open. |
| 2026-12-06 | M1 passed the populated 1360×900 Main overlay with all ten measured borders aligned. The capture uses the artboard's rendered 236 px folder pane through persisted settings while keeping the 220 px default. A native KWin wheel run on 100k rows submitted 60.05 buffers/s at 60 Hz, and the 10k-directory tree expanded in 4.4 ms from mouse release to buffer submission. Advance to M2. |
| 2026-12-06 | M2 Extract To and Extract Here submit xc jobs, including real conflict questions. The destination preview is read-only and wraps Extract Here outputs in atomically reserved directories when needed. Native KWin verified Keep both and a byte-for-byte 1 GB Extract Here result. Frame-time and remaining M2 checks stay open. |
| 2026-12-06 | Use xc BRW-4 for Open and View rather than an interim extract request. Keep each copy through the browser window's lifetime. A private per-process workspace and advisory locks let startup reap abandoned copies without touching a live instance. |
| 2026-12-06 | Save each terminal extraction request and result as versioned JSON beside its full log. Preserve Unix path bytes for retry, and never include interactive answers. A normal quit waits for the writer off the UI thread. |
| 2026-12-06 | Extract To moves an unchanged single-volume source through the desktop Trash portal only after all requested entries succeed without skips. Extract Here and Retry failed leave the original in place. Free space for each destination root is measured off the UI thread. |
| 2026-12-06 | Virtualize the last 10,000 visible log lines and keep streaming the full log. Native KWin verification of 1 GB across 1,250 files measured 3.46–6.75 ms for steady progress frames, but the first progress frame took 11.87 ms. Keep the strict 8 ms gate open. |
| 2026-12-06 | XE-5 uses a dedicated Secret-backed input so general text-field edit history and clipboard export never hold a password. The default oo7 Secret Service backend saves only with explicit consent after a successful extraction, keyed by the archive's raw path, size, and mtime. The current batch is one job and never shares a credential with a different job. Confirmed against FakeRunner and an isolated Secret Service; real prompts still need ENC-1. |
| 2026-12-06 | XE-6 uses cancellable Plasma JobViewV3 entries for jobs still active after one second. Successful jobs dismiss the transient progress view and post a separate notification with Show in folder. Native Plasma verified progress on two simultaneous extractions, a targeted cancel, and opening the destination in Dolphin. Unknown byte totals fall back to item counts in both surfaces. |
| 2026-12-06 | The 1 GB benchmark after XE-6 still misses the strict first-frame gate: 11.09 ms for the first frame and 3.09–5.09 ms thereafter. A separate scratch probe measured 9.97 ms through layout/prepaint versus 0.18 ms building elements on its first progress frame. Investigate the layout/prepaint path before marking M2 complete. |
| 2026-12-06 | A GPUI probe found 12.04 ms shaping a blank progress label. Omit empty text elements and shape each visible log row as one styled line. The native extraction still verifies all 1,000,000,000 bytes and 1,252 log lines, but repeated elapsed measurements miss 8 ms, so keep XE-3 open. Record full benchmark details in `docs/m2-verification.md`. |
| 2026-12-06 | Cache the unchanged archive browser during progress redraws and drain xc's event queue on a worker. Final native KWin runs all verified the 1 GB output and 1,252 ordered log lines. Two runs peaked at 6.23 and 7.50 ms. Two peaked at 8.60 and 10.04 ms. M2's 1 GB case and functional exit pass. Keep the repeat-run ceiling open under M4 and advance to M3. |
| 2026-12-06 | XC-2 maps the six compression presets to each engine-advertised range. Normal is the engine default, Store requires level zero, and plain TAR has no numeric level. The headless test checks every supported range before the presets are wired into Add and Convert. |
| 2026-12-06 | XC-1 uses xc's writable formats and the shared job flow. Use filenames only to distinguish archive-opening drops from ordinary source drops onto an empty window until cheap engine probing is pinned. Native KWin verified `--compress`, both overwrite choices, the KDE save chooser, and the General artboard. xc created and listed each writable format, including RAR on this host. |
| 2026-12-06 | XC-4 chains an xc Test after Create by default and offers Trash only after both stages are clean. Preserve source tree and output identity across the two jobs. Reuse GIO's Freedesktop Trash implementation for files and directories, without a delete fallback. An injected truncated ZIP left the originals untouched, and native KWin verified a successful two-directory move with restore metadata and separate job records. |
| 2026-12-06 | XI-1 through XI-4 passed local acceptance. Keep Test whole-archive on the pinned engine, and populate the report with its summary and actual failures and warnings. Use a single streaming read for archive-file checksums. Native KWin verified clean and damaged ZIPs, Summary values, three independent digest matches, and the Info artboards. Keep selection testing, repair, and member checksums unavailable until xc can serve them. |
| 2026-12-06 | XC-6 passed local acceptance. Reuse Add's capability and level controls in the compact Convert dialog, reject the input as an output even through aliases, and show the metadata limitations xc actually returns. Verified all six directional conversions among ZIP, 7z and TAR.ZST, and the native overwrite and result-tab flow. |
| 2026-12-06 | XC-3 passed local acceptance. Keep unavailable Advanced, Encryption, and Comment controls visible and inert. Save only the format, compression preset, and verification choices in named profiles, with separate consent still required to move originals. Native KWin verified the tab artboards and a saved 7z Ultra profile used after restarting the app. |
| 2026-12-06 | XE-8 stages the selected roots off-thread in the private member run and offers only their copies. Enforce the 1,000-entry and 512 MiB caps before extraction. GPUI 0.3.5 needs a second gesture if the pointer leaves before staging finishes. Native KWin verified a file and folder drop into both Dolphin and xxplorer. M3 passes locally and work advances to M4. |
| 2026-12-06 | XD-1 passed local acceptance. Dolphin actions use a dialog-only window and a sequential extraction queue. Reuse opted-in passwords only for that batch, discard rejected ones, and wait for the job history before exiting. Native installation and `xdg-open` on .7z pass under isolated XDG paths without changing the user's defaults. The MIME list reflects readable archive containers. Bare stream routing remains open. |
| 2026-12-06 | XD-2 passed local acceptance. The browse window owns the session D-Bus service. CLI requests keep raw path bytes, standard desktop requests use local file URLs, and standalone action windows stay separate. Native KWin opened three archives from Dolphin in one window, applied forwarded Wayland tokens, and verified cold D-Bus activation. |
| 2026-12-06 | For XD-3 bare streams, prefer xc's real archive index and otherwise use its single-file Decompress job when the bare suffix and codec signature agree. A compressed empty file is still a stream. Headless tests cover real output, non-UTF-8 paths, history, and overwrite checks. Do not advertise stream types until desktop routing is verified. |
| 2026-12-06 | XD-3 passed local acceptance. Advertise bare stream types only up to the compiled codecs and keep their UI distinct from archive member lists. Native KWin opened gzip, bzip2, xz, and Zstandard through the installed association. Dolphin Extract Here and a browser overwrite both produced exact output, preserved the source, and wrote Decompress records. In a mixed batch, a stream conflict asks for replacement while keeping the selected destination. |
| 2026-12-09 | BLACKBIRD: the theme, decorations, scale, widgets, `bb` components and fonts move to the suite's kit, `crates/gui/blackbird`, shared with xxplorer; xt-ui's copies are deleted. xxtract stays Blackbird with its red accent; `XCAL_XXTRACT_THEME` picks another of the kit's themes (`blackbird-light`, `dark`, `light`, `high-contrast`, or `system`, which follows the desktop), and `XCAL_XXTRACT_SCALE` replaces `XXTRACT_SCALE` (still read). Toolbar labels widen their button rather than wrap in the wider Geist. |
| 2026-12-11 | XD-4 adds a Settings dialog with Apply and Cancel, per-archive view overrides, extraction defaults, configurable byte limits for temporary copies, and a keyring switch. Extract Here respects the saved conflict policy. The installer uses Cargo's reported executable path in the monorepo. |
| 2026-12-11 | M4 release verification covered Settings, a native KWin Main artboard comparison, a real full destination and archive removal, and 100k-entry browsing. Prewarming progress fonts and keeping the existing window size for Extract Here brought all three 1 GB runs under the 8 ms frame target. See `docs/m4-verification.md` for measured results and open quality gates. |
| 2026-12-11 | Extraction preparation owns its cancellation token and releases an unused empty wrapper on stop. Confined replacement of an existing regular file now stages the new contents in the same directory and publishes them after a successful write. Real archive and stream cancellation tests preserve the original bytes. A 144 Hz virtual run reached 140.56 fps on the 100k-entry ZIP, with a 22.66 ms worst main-thread frame. |
| 2026-12-11 | Native keyboard checks verified Replace, Stop extracting, and opening and cancelling the GTK portal chooser. Engine tests also cancel during Test, output finalization, codec flush, and the RAR helper phases. Five fresh virtual KWin sessions submitted the first buffer in under 200 ms. D-Bus opening the 100k-entry ZIP in a running browser populated the list in 462.4–486.0 ms. |
| 2026-12-11 | Reuse xc's DOS-to-local-time conversion for consecutive ZIP timestamps that match. The 100k-entry benchmark spent 10.4–15.6 ms opening the index after the change, down from 228.9–250.1 ms. An alternating desktop run showed the populated list in 116.8–175.8 ms after the change. |
| 2026-12-11 | Reuse the tree builder's child lookup, compare numeric name runs in place, and move safe labels into the row snapshot. Three alternating desktop runs populated the complete 100k-entry ZIP in 73.7–87.4 ms, with identical benchmark pixels. The Add dialog now stops any source snapshot for a requested Trash handoff when it closes. |
| 2026-12-11 | Tab closure and refresh now cancel pending tree and folder work. New list and search requests cancel the previous view worker. A private 144 Hz compositor reported 60.0 and 63.8 presented commits per second for the updated metadata cells under concurrent host load. The display-rate and 8 ms checks stay open. |
| 2026-12-11 | Paint the fixed-width Details metadata in one canvas per row. In alternating private 144 Hz runs on the 100k-entry ZIP, the updated build presented 95.29–110.15 commits per second, compared with 59.54–71.82 on the baseline. KWin captures at the Main artboard and with narrow columns at 125% app scale matched pixel for pixel. |
| 2026-12-11 | Group the clipped Details metadata glyphs in one paint layer per row. The paired 144 Hz runs used about 5% less main-thread CPU per draw. Display-rate presentation and the 8 ms gate remain open. |
| 2026-12-11 | Recognize ZIP members written with Unix permissions and no file type. Bump the xc browse cache version and verify F3 opens a byte-for-byte copy of a file written by Python's `zipfile.writestr`. |
| 2026-12-11 | Replace pending job questions with `Cancelling…` as soon as the engine accepts a stop. In three private Wayland runs, the browser observed `Cancelled` within 99 ms of clicking Cancel during a 1 GB extraction. |
| 2026-12-11 | Honor a stop requested after output has already been published. Keep the successful result on screen and stop automatic verification, Trash handoff, and the rest of the batch. |
| 2026-12-11 | Check cancellation while reading holes in sparse TAR members. Two native Test replays recorded Cancelled within 97 ms on a 128 GiB logical member. Sparse extraction cancellation preserved the existing file, and retry restored the member. |
| 2026-12-11 | Draw the Details filename and extension badge together. Two paired 144 Hz runs presented 112.65 and 126.58 commits per second, up from 105.53 and 100.32. KWin captures matched at both checked scales. The physical-display and 8 ms checks remain open. |
| 2026-12-11 | Keep the existing Details renderer after testing a shared text layout cache and a combined row canvas. The cache slowed varied metadata, and the combined canvas had mixed results in both run orders. Stage local executable updates beside the destination and verify that an interrupted copy preserves the prior installation. |
| 2026-12-11 | Report conversion staging separately from encoding. Cancel during staging preserved both archives and removed temporary files in two native runs. A successful conversion verified the ZIP CRCs for all 1,250 files. |
| 2026-12-11 | Measure actual Wayland presentations while scrolling the 100k-entry ZIP. The private 144 Hz probe measured 133.07 presentations per second, with a 20.33 ms slowest draw. The physical 143.933 Hz test waited for desktop idle and did not launch. Both performance gates remain open. |
| 2026-12-11 | Make the Folder and Details pane dividers keyboard reachable and expose their widths through AT-SPI. KWin applied and saved width changes from AT-SPI. Private Wayland captured both focus rings, and the normal window passed the keyboard and persistence test. |
| 2026-12-11 | Give the Details headers one Tab stop with arrow navigation, sorting, width adjustment, and a keyboard route to the visibility menu. Private Wayland saved width and visibility changes and scrolled the focused Method column into view. The resting KWin layout matched the prior build and the Main artboard pane borders. |
| 2026-12-11 | Keep the current Details renderer after testing three ways to cull metadata before text shaping on the varied 100k-entry ZIP. Each raised main-thread CPU per draw at default column widths. The existing renderer already clips glyph painting. |
| 2026-12-11 | Separate scene construction from graphics submission with an instrumented release. KWin hardware feedback on the physical 143.933 Hz output measured 143.67 and 121.28 presentations per second, with maximum draws of 10.19 and 15.41 ms. Scene construction used the most CPU in all slow draws. Continue performance work in scene construction and keep both gates open. |
| 2026-12-11 | Revert the blank lock-cell experiment. Replacing it with padding matched KWin pixels, including mixed lock states, but did not consistently reduce layout and prepaint CPU time at default widths. |
| 2026-12-11 | Expose Details metadata as AT-SPI table cells, with visible column indexes and virtual row positions. Native KWin verified all nine cells after accessibility was enabled in an open window and eight when Size was hidden. |
| 2026-12-11 | Open the archive entry context menu with Shift+F10 or the Menu key. Retain a multi-selection when the cursor is part of it. Otherwise use the focused entry, or the first visible entry when there is no cursor. Native Wayland verified menu activation and focus restoration in all three list views. |
| 2026-12-11 | Use the current viewport and row height for Page Up and Page Down in all three views. The GPUI regression exercises Shift selection after resizing the window and keeps the scrolled location when switching views without a focused entry. |
| 2026-12-11 | Report deferred hard links and directory metadata as Finishing extraction. Cancel stopped a 1,800-link job within 154 ms in both native runs and preserved the extracted target. Retrying forward hard links into the same folder remains open. |
| 2026-12-11 | Queue forward hard links during replacement and resolve them after restoring the archive's target entries. A native retry over cancelled output restored all 1,800 aliases to the restored target inode. |
| 2026-12-11 | Revert the Details row shaping cache. The same-draw probe measured about 0.14 ms less shaping CPU per 30 visible rows. Full scroll presentation did not improve across paired runs. |
| 2026-12-11 | Run Extract To with selected items through xc's indexed extraction request. Keep raw paths and conflict settings in job history. Native Wayland restored a selected hard link from its unselected archive target and preserved the stale local file with the target's name. |
| 2026-12-11 | Stage drag-out by entry ID from the open archive index. Count logical bytes after xc resolves hard links, including the bytes materialized for targets outside the selection. View and Open also check the resolved payload size before making a temporary copy. |
| 2026-12-11 | Record the single-root-folder check when opening the archive index. Two private Wayland replays on a flat 100,000-entry ZIP reduced median warm Extract To response from 38.43 and 40.07 ms to 23.63 and 30.11 ms. |
| 2026-12-27 | macOS port started at the owner's request. The Linux-only parts (Wayland activation, D-Bus instance, portals, Secret Service, GIO Trash) are behind `cfg`; on a Mac the native chooser and NSFileManager's Trash stand in, and the keyring setting shows disabled. Finder's right-click menu gets Extract Here and Extract To… as system Services, answered by the one running app in the standalone windows of XD-1. `scripts/install-macos.sh` builds with xc's vendored libarchive and installs into `~/Applications` without changing which app opens archives. Open: Keychain, notifications, a Mac CI job, menu labels that say Cmd. |
| 2026-12-27 | The default look is xxplorer's design system (owner): Dark with the red background tint, accent `#e5484d` and 85 % scale, in place of Blackbird. The sidebar stands on the window and stays without an archive; the content is one rounded panel with xxplorer's 48 px header, "/" breadcrumbs, tabs, menu row, 28 px toolbar buttons, neutral rounded selections and sentence-case captions. The tabs are above the menu row (owner). `xt-ui/src/chrome.rs` holds the shape. Blackbird keeps its bars and the artboard's metrics behind `XCAL_XXTRACT_THEME=blackbird`. The tint rule moved from xx-ui into the kit (`Palette::with_tint`), so both apps share it. This replaces the theme line of §3.2 for the default look; the artboards still show Blackbird. Open: a KWin screenshot of the new look. |
| 2026-12-28 | Use Windows shell file dialogs, the native window frame, and the Recycle Bin. Scope browse activation to the same Windows account and sign-in session with the suite's named-pipe transport. Keep Extract Here, Extract To and Compress as standalone actions. Explorer registration is per user and leaves default associations alone. The Windows app shares xc's engine, including its bundled libarchive and Windows extraction path checks. |
| 2026-12-28 | Verified the x64 MSVC debug build on Windows with two ZIP archives in one browser, the native Open dialog, a standalone ZIP creation and integrity check, and three byte-for-byte matches from a standalone Extract Here job. Tested Explorer registration and removal in an isolated registry key and checked that the existing default association survived. In xc-core, native tests cover junction confinement, hard links, archive marks, directory timestamps, overwrite and rollback. The KWin artboard comparison remains open. |
| 2026-12-28 | Prototype the first Explorer menu as an MSIX COM surrogate. The handler uses cached Shell metadata and hands a bounded UTF-16 path list to one xxtract process on an inherited handle. Keep the registry script for classic menus. Quick ZIP and 7z use the engine's verify-before-publish job, and the Windows ZIP writer explicitly emits UTF-8 names. |
| 2026-12-28 | Encrypted creation is opt-in in Add to archive. The request records the encryption choice and takes its password separately as a Secret. The engine verifies AES ZIP and 7z outputs before publication. ZIP names stay visible and 7z hides them. Locked archives can use the Extract To form before the engine asks for the password. |
| 2026-12-28 | Windows Open and View check the extracted copy's file type before invoking the Shell. Scripts, executables and installer packages can be extracted without running them from the browser. Windows extraction reports the destination path for a sharing violation and offers a retry after the user closes the file. |
| 2026-12-28 | Group file selections with the engine's split archive discovery. Keep the first selected part as the input and preserve the order of other archives. Show the volume count and disable moving source parts to the Recycle Bin after extraction. Explorer shows archive actions for recognised numbered parts using the same extension list as the package. |
| 2026-12-28 | Verified Windows ZIP and 7z edit jobs against locked originals and Unicode member names. Release the browser's old index before publishing an edit on Windows. Carry the source archive's download mark to the verified replacement. |
| 2026-12-28 | Dropping files onto the member list, Rename and Delete send a `CheckedEdit` job. Confirm replacements before starting. Bind the edit to the open index's file revision, verify the output before publishing, and reopen the edited tab when the job finishes. |
| 2026-12-28 | Open supported nested archives in temporary read-only tabs. Default their extraction and conversion output to the outer archive's folder. Copy selected members for Explorer using the bounded native drag staging and preserve any newer clipboard write. |
| 2026-12-28 | Windows Credential Manager starts disabled and requires consent for each saved password. Keep one local credential per archive path and tie it to a file revision. Windows completion notifications publish an opaque tag and resolve it to a result inside the running app. |
| 2026-12-28 | Populate Add's method, level, dictionary size and thread controls from xc's capabilities. Keep the format's fixed solid mode visible. Extend named profiles with compression choices and keep the existing per-job overwrite confirmation. |
| 2026-12-28 | Verify the bytes of the Windows candidate by unpacking its MSIX, checking the advertised archive extensions and querying the enclosed COM server for six Explorer selections. The optional portable ZIP shares the executable, runtime and notices. Its marker keeps notification registration off, and classic Explorer commands are opt-in. |
| 2026-12-28 | Classic RAR fixtures on Windows are checked against 7-Zip's stored local times because classic RAR does not record a UTC offset. Keep their 100 ns timestamp fractions in the pinned shared libarchive build. |
| 2026-12-29 | Windows Settings controls each of the eight MSIX Explorer commands per user. The COM handler reads the preferences during menu discovery, hides empty menus and rejects invocation of a disabled command. Keep Windows Default apps in charge of file associations. The portable registration script accepts a separate list of classic commands to omit. |
| 2026-12-29 | Offer Copy for staged archive member drags on Windows so dropped items remain usable after xxtract removes its staging folder. Send one completion notification after a standalone batch reaches its summary. Its opaque tag activates the summary window, and closing that window dismisses its notification. |
| 2026-12-29 | Name the attempted output path when archive extraction or stream decompression cannot prepare a destination. Surface the alert to Windows accessibility tools and provide permission, storage or network recovery guidance. Keep unavailable shares distinct from missing folders in destination previews and overwrite checks. |
| 2026-12-29 | Send Windows taskbar progress to the window that owns the job. Mark a window paused while an engine question needs an answer, and let the browser's Needs attention control reopen that question. Expose the progress phase as an accessible status, including cancellation. |
| 2026-12-29 | Request deferred MSIX updates on Windows 11 24H2 and later. Include the Windows release and recovery guide in both packages and emit it with its own checksum. Verify the timestamps and signatures on the exact signed MSIX and its unpacked executable and Explorer DLL. |
| 2026-12-29 | Preview quick ZIP and 7z filenames in Explorer using cached item paths and attributes. Use generic titles when the selection spans folders or includes the suggested output. Check the destination and file identities in the app before offering a write. |
| 2026-12-29 | Keep a warning in each batch result and its copied details, prioritizing a Mark of the Web warning when present. Use the engine's completed status for an archive that finished before a stop took effect, and leave the remaining selections unstarted. |
| 2026-12-29 | Apply the per-input folder choice to both archives and bare streams in an Extract To batch. Preview the next numbered folder without creating it, expose the full output path to assistive technology, and reserve the folder when the job starts. |
| 2026-12-29 | Whole-archive Test uses xc's existing interactive authentication before the integrity pass. Keep the regular archive open through both steps, use the integrity reader's diagnostics when indexing cannot read a damaged archive, and identify the operation as testing in its password prompt. |
| 2026-12-29 | Keep staged Windows drag copies for asynchronous consumers only after the Shell accepts the drop. Release staging on a worker after a cancelled or rejected drop and wait for the native drag during window cleanup. |
| 2026-12-29 | Add a Windows PowerShell smoke test for signed per-user install, upgrade during an active extraction and uninstall. Check the release files before deployment and record evidence after testing the saved Explorer preference, ZIP default and extracted files. |
| 2026-12-29 | Exercise Explorer menu discovery against a real dehydrated Windows Cloud Files placeholder and prove the provider is live with a control read. Distinguish disconnected cloud providers from missing paths and tell users how to recover the affected file or choose a local destination. Expose the browser's failed-open message and recovery action as one accessibility alert. |
| 2026-12-29 | Restore keyboard focus when a stopped job shows its result and when the batch summary opens. Give each archive result an accessible name with its outcome and output path, and identify the archive on each Open folder action. |
| 2026-12-29 | Report an explicitly skipped password as Skipped in the app when authentication leaves the archive unreadable. Continue with the next selected archive and retain the engine's original error in the job receipt. |
| 2026-12-29 | Offer the Explorer menu choice on first launch from Start for an installed MSIX account without a saved preference. Reuse the Settings command mask so either choice survives upgrades. Direct archive and standalone launches keep their normal flow. |
| 2026-12-29 | Match the menu headers' accessible expanded state with expand and collapse actions. The installed package check uses a window-targeted click to open Tools when testing an older version. |
| 2026-12-29 | Use the archive browser's own native window handle as the owner for its clipboard handoff. A selection can finish staging after focus has moved to another window. |
| 2026-12-29 | Write split ZIP and 7z sets beside the archive path using `.001`, `.002` and later names. Publish through the engine's recovery journal and refuse occupied archive names and existing parts. Use the first part for testing and revealing the result. Keep the originals when creating a split set. |
| 2026-12-29 | Give the extraction conflict prompt, both file comparisons and the Keep both output name explicit accessibility labels. Preserve the existing dialog layout and conflict controls. |
| 2026-12-29 | Exercise ZIP and 7z edits through the same browser replay and cancel a staged rewrite at verification in the Windows engine test. Exercise XZ dictionary and thread profiles separately because the encoder accepts one of those controls per request. |
| 2026-12-29 | Keep the Explorer SHA-256 command off until enabled in Settings. Use cached selection attributes when showing it. Verify references against the files the user selected, and copy calculated hashes with filenames. |
| 2026-12-29 | Check whether Windows can preserve file permissions before creating a private extraction staging directory. Report unsupported destination operations as filesystem errors. Include the output path in write failures and expose the explanation and recovery action together to Windows accessibility tools. |
| 2026-12-29 | Expose the locked archive tab's password prompt and rejected-password explanation as an accessible alert. The encrypted Add interop test asks 7-Zip to verify and extract each output, with the fixture password supplied through standard input. |
| 2026-12-29 | Test a named bare compressed file through the same xc codec used for decompression. Read the whole stream without publishing a file and report one tested file. Keep TAR integrity checks for compressed TAR, including TAR with a bare suffix. |
