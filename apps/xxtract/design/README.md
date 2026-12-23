# xxtract design reference

The UI source of truth for xxtract. Copied 2026-12-06 from the owner's private claude.ai design
canvas ("xxtract — 7-Zip / WinRAR-class archive manager · Blackbird, red accent",
`https://claude.ai/artifact/18PGQKDWp93ySWEi42UGqM`), so no agent needs access to claude.ai.
If the canvas changes, re-copy the files and note the date here.

## Files

| File | Artboard | Size (px) |
|---|---|---|
| `Main.dc.html` | Archive window: title/location bar, menu bar, archive tabs, command toolbar, folder tree, file list, details panel, status bar (interactive: click rows) | 1360 × 900, fluid |
| `AddToArchive.dc.html` | Add to archive: General / Advanced / Encryption / Comment tabs (interactive) | 880 × 720 |
| `Extract.dc.html` | Extract to…: destination tree, paths, overwrite policy, options (interactive) | 880 × 660 |
| `Progress.dc.html` | Progress: extracting with stats grid and live log (interactive: Pause, Hide log) | 720 × 580 |
| `Info.dc.html` | Archive info: Summary / Test results / Checksums tabs (interactive) | 820 × 640 |
| `Password.dc.html` | Password needed (interactive: Unlock toggles the error) | 520 × 360 |
| `Overwrite.dc.html` | Replace file? conflict dialog | 640 × 420 |
| `canvas.json` | Canvas index: frame sizes and titles. Ignore the stray notes "phanteks case fan" and "IRC client mockup": they are leftovers unrelated to xxtract. |
| `theme/blackbird-red.css` | **The tokens xxtract uses**: Blackbird with the amber accent swapped for red (`--accent #ef4444`). Every `var(--…)` in the mockups resolves here. |
| `theme/bundle.css`, `theme/bundle.js` | The Blackbird component kit the mockups mount (`Blackbird.Button`, `IconButton`, `SegmentedControl`, `ProgressBar`, `StatusDot`, `LabelChip`, `SidebarItem`, `Checkbox`, `TextField`, `StatCard`). Read the CSS for exact component metrics (heights, paddings, radii, states). |
| `theme/blackbird-tokens.json` | The Blackbird design system's full token file, from xxplorer `design/ds/blackbird/tokens.json` (amber accent). Type scale, spacing, radii, shadows, sizes. |
| `theme/blackbird-amber.css` | xxplorer's Blackbird CSS tokens (amber), for diffing against the red variant. |

## How to read them

- `.dc.html` files are HTML mockups. They reference `./support.js` from the canvas runtime, which
  is not checked in; the markup, the inline `style="…"` attributes and the `<script data-dc-script>`
  sample data are what matter. **Inline styles are the spec**: take every size, colour and gap
  from them, resolved through `theme/blackbird-red.css`.
- `<x-import component-from-global-scope="Blackbird.X" …>` is a Blackbird component with the
  given props; its look is in `theme/bundle.css` (`.bb-*` classes).
- Sample data (Holiday Photos.part1.rar, IMG_4471.CR3, …) is illustrative only.
- Fonts: IBM Plex Sans (400/500/600) and IBM Plex Mono (400/500).
- Icons are inline stroke SVGs (16 px, stroke 1.75, round caps/joins); copy the path data into
  `assets/icons/` rather than redrawing.
