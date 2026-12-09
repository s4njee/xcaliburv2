# Spike 6: mkit components vs the design — results

Plan §2.4, §9 M0. mkit @ `7d4511a`, gpui-pre 0.3.5, KWin 6.8.2, theme `SHADCN_DARK`.
Screenshots: `docs/screens/m0-spike-mkit-components.png` (mkit only) vs
`docs/screens/m0-shell-list-shadcn-dark.png` (hand-built shell following `design/Main.dc.html`).

**Verdict: mkit builds and themes correctly on Linux and is the right base for dialogs, fields
and menus, but six of the eight components the main window needs lack the slots the design
uses. The main-window chrome stays hand-built in `xx-ui` (on mkit's `Theme` tokens), and the
gaps go upstream to mkit as issues/PRs.**

| Component | Renders on Linux | Matches design? | Gap | Use in xxplorer |
|---|---|---|---|---|
| `search-field` | yes | yes (icon, placeholder, 32 px, border) | no trailing key hint ("Ctrl+F") | **Use** (already in `Shell`) |
| `breadcrumbs` | yes | close | no leading icon on a crumb (design has a home icon); no click-to-edit path mode | Custom for now; upstream icon slot |
| `segmented-control` | yes | no | text labels only; design is icon-only with tooltips | Custom; upstream icon items |
| `sidebar` | yes | no | items are label-only: no icons, no section headers, no trailing accessory (eject), no usage bar; draws its own bordered panel | Custom; upstream sections + icon + accessory |
| `context-menu` | yes | close | no icons, **no separators**, no destructive style for "Move to trash"; shortcut labels are normalised ("Ctrl+Shift+C") | Use from M4 once separators land upstream; otherwise wrap |
| `data-table` | yes | partly (cell renderer allows icons) | **not virtualized** (one div per row per frame), bordered card styling, String cells | **Don't use** for the file list (spikes/big-list); fine for small tables (properties, conflicts) |
| `virtual-list` | yes | n/a | label-only rows; fixed viewport height | Not used; views use `uniform_list` directly |
| `tooltip`, `key-hint`, `dialog`, `text-field`, `select`, `switch`, `progress` | built; not exercised visually here | — | — | Use as planned (§2.4) |

Other observations:
- Accessibility: mkit components set AccessKit roles/labels (`gpui_pre::accesskit::Role`) —
  gpui-pre 0.3.5 has an accessibility tree. Plan R5 is less severe than assumed; xx-ui's
  custom chrome must set roles/labels the same way (M2 task).
- mkit's `ColorTokens` lacks `muted`, `input-border`, `subtle-border`; `xx_ui::theme::Palette`
  derives them per theme from `design/mkit-tokens.json`. Upstream: expose them in mkit-core.

Upstream asks (file against `s4njee/mkit`): ContextMenu should occlude what's beneath it and create its focus handle eagerly (found in M1: `focus_handle()` before first render returns a detached handle); virtualize DataTable; icon slots for
SegmentedControl/Sidebar/ContextMenu/Breadcrumbs; sidebar sections; context-menu separators and
destructive items; key hint in SearchField; `muted`/`input-border`/`subtle-border` tokens.

## Reproduce

```bash
cargo build --release -p xx-spikes && target/release/spike-mkit-components
```
