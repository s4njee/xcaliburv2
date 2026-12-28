# xxbackup design reference

The UI source of truth for xxbackup. Copied 2026-12-06 from the owner's private claude.ai design
canvas ("xxbackup — enterprise backup · Blackbird, indigo accent",
`https://claude.ai/artifact/UjYvZxfTHLnXe9LKpHb5ZV`), so no agent needs access to claude.ai.
On 2026-12-19 the owner supplied an updated **xxplorer Dark** screenshot. All six local
artboards use its near-black red tint. The three main views keep the sidebar on the canvas
and put the toolbar, content and status bar in one inset panel. Preserve this layout, the
local stylesheet, typography and selection states when refreshing the canvas. The canvas component names still identify the original controls.

## Files

| File | Artboard | Size (px) |
|---|---|---|
| `Main.dc.html` | **Overview**: title bar (daemon chip, global snapshot search, Back up now, Restore…), sidebar with the 3-2-1-1-0 score card, stat cards, 3-2-1-1-0 checklist, 24 h traffic chart, plans table with RPO bars, status bar | 1440 × 900, fluid |
| `Snapshots.dc.html` | **Snapshots**: timeline grouped by day and retention tier (interactive: click a snapshot), file list with change and BLAKE3 columns, versions panel with storage location (part + member) | 1440 × 900, fluid |
| `Repositories.dc.html` | **Repositories**: list with backend, role, encryption, immutability, health; selected repository's integrity stats, keys, and the stock-tool recovery commands | 1440 × 900, fluid |
| `PlanEditor.dc.html` | **Edit plan** dialog: Sources / Schedule / Retention / Destinations / Hooks / Advanced tabs (interactive: tabs switch) | 1100 × 800 |
| `JobProgress.dc.html` | **Backup in progress** dialog: phases, progress, stats, upload sparkline, parts in flight, live log | 820 × 640 |
| `Restore.dc.html` | **Restore** wizard: what, where (interactive: original / other folder / archive), conflict policy, dry-run numbers | 880 × 680 |
| `canvas.json` | Canvas index: frame positions, titles, notes. |
| `theme/xxplorer-dark.css` | Active theme. Load after the component kit. The parity test in `xb-ui/src/theme.rs` checks xxplorer’s Dark palette with its red background tint and a red accent selected from the reference. |
| `theme/blackbird-indigo.css` | Original canvas colours retained for the shared kit’s regression test only. |
| `ds/blackbird/tokens.json` | The Blackbird design system's token file (dark and light), copied from the owner's Blackbird design-system artifact. |
| `ds/blackbird/components/bundle.css`, `bundle.js`, `index.d.ts` | The Blackbird component kit the mockups mount (`window.Blackbird`: Button, IconButton, SegmentedControl, ProgressBar, StatusDot, Rate, LabelChip, SidebarItem, Checkbox, Toggle, TextField, StatCard, Sparkline, ThroughputChart, VolumeMeter, SettingsRow, Banner). Read `bundle.css` for exact metrics and `index.d.ts` for props. |

## How to read them

- `.dc.html` files are HTML mockups for the canvas runtime (`./support.js`, not checked in). The
  markup, the inline `style="…"` attributes and the sample data in `<script data-dc-script>` are
  what matter. **Inline styles are the spec**, resolved through `theme/xxplorer-dark.css`.
- `<x-import component-from-global-scope="Blackbird.X" …>` is a Blackbird component with those
  props; map each to GPUI as in xxtract plan §3.5 (`bb::` wrappers over mkit).
- Sample data (ws-0417, alice, thesis.tex, s3-eu-central, …) is illustrative only.
- Use Inter for the interface and OpenMono for paths, sizes, hashes and logs. The stylesheet
  loads the same local font files as GPUI. Body text is 13 px with a 20 px line height.
- The canvas uses glyphs (▶ ⌕ ✕ ▸ ▲ ▼). In GPUI use [the stroke icons](../assets/icons/)
  via `xb_ui::assets::Icon`. Keep ▲/▼ for rates. The [coverage test](../crates/xb-ui/tests/assets.rs)
  maps the artboard controls to their icons.
- Not drawn yet: Hosts and Reports (fleet, M5). Draw them on the canvas before their stories start.
- The jobs list, Settings (GUI-8) and the guide (GUI-9) were built without an artboard, from the parts of the
  other pages.
