The look of the xsync benchmark lab (lab2.mk7s.dev): a dark, quiet **experiment record**. Translucent paper over a slow ink background, hairline rules instead of boxes, light-weight system type, and one green accent that means "live" or "current". Everything is square, nothing has a shadow, and every number on the page is a real measurement.

## Content fundamentals

- **Voice: a lab notebook.** Plain declarative sentences, written by the engineer for a reader who wants evidence. "Transfers, paired comparisons, and the machines behind them." "Every cell xs-c++ wins becomes the engineer's next tuning step."
- **Titles are sentences with a full stop**: "Live experiments.", "Experiment analysis.", "Transfer runs." Sentence case everywhere; never Title Case.
- **Questions are questions**: "Can xs-rs beat xs-c++?" Verdicts are short sentences with the number: "xs-rs wins: 6% faster", "xs-c++ wins: xs-rs takes 1.66×".
- **Name things exactly**: run ids (`PS-d113a66c9766-fresh`), hosts (neo, freya, mars, VPS A), commits (`d113a66c9766`), flags (`-a -j4 -5`). Use the arrows the record uses: `↔` for a link between two machines, `→` for a one-way transfer.
- **Join metadata with " · "**: "Oct 21, 09:46 PM · vps · 9 samples".
- **Eyebrows** are written in sentence case and uppercased by CSS: "The experiment record", "Live observations", "Runner on VPS A".
- **Status words are lowercase**: live, complete, screening, queued, running, invalid.
- No emoji, no exclamation marks, no marketing adjectives. Times are 24-hour or "Oct 21, 2026, 4:00 AM" with the timezone named once (America/Chicago).

## Colour

- Paint `<html>` with `record-paper`. Put every section, the topbar and cards on `record-surface` (60% paper) so the ink background shows through; raised things (toasts, hovered rows) on `record-panel-surface`.
- Text has three steps: `record-text` for titles, values and the current item; `record-muted` for prose and idle links; `record-label` for uppercase labels, table headers and timestamps.
- `record-green` is the only accent. Use it for: the brand dot, the live badge, the selected/current item, links inside the record, the winner in a comparison, pressed buttons, focus rings, progress fill and the 2px note rule. Never as a large fill; text on a green fill uses `on-green`.
- State colours: `record-blue` = queued, `record-amber` = running, `status-danger` = invalid/failed, `status-warning` = caveat. Each always comes with its word.
- Charts: `performance-fast` (blue) for the better side of a comparison, `performance-slow` (red) for the worse, `chart-control` for the control/reference arm; series beyond that take `chart-1`…`chart-10` in order.
- Contrast notes (kept exact from the source): `record-label` on light paper is 4.4:1; `record-blue` on dark and `record-amber`/`performance-slow` on light are for marks, not small text; `record-rule` (1.3:1) is decorative and never the only edge of a control.
- Themes: **Dark (Record)** is the default and the identity. **Light** keeps the same structure with ink-on-paper colours. **High contrast** raises every text step and the rule to `#888`.

## Type

- System faces only: `sans` (-apple-system, BlinkMacSystemFont, Segoe UI) and `mono` (ui-monospace, SFMono-Regular, Menlo). No web fonts.
- **Weight 400 everywhere.** Size and negative tracking make hierarchy, not bold. The single exception is the `brand` wordmark at 500.
- Large sizes track tighter: `readout` 42px/-1.8px, `page-title` 32px/-1.2px, `section-title` 25px/-0.75px, `stat` 23px/-0.7px.
- Reading copy: `body` 14px, `small` 12px/1.7 for secondary prose, `caption` 11px for status lines; long prose gets 1.7–1.85 line height and a `prose-max` measure.
- Labels: `eyebrow` 10px uppercase, 1.8px tracking (1.35px in table headers and `dt`); `micro` 9px uppercase inside notes.
- Numbers use tabular figures. Code and flags use `mono` at 12px with no background chip.

## Space, rules and shape

- Rhythm is `space-24` between and inside sections; `space-18` inside a runner; `space-12`/`space-10` in table cells; `space-28` between nav links.
- Structure comes from **1px `record-rule` hairlines** (`stroke-hairline`): a rule above each block, between list rows, between stat columns, under the topbar. Cards have no border and no fill of their own beyond `record-surface`.
- `radius-none` on everything. `radius-bar` (2px) only on contest bars; `radius-dot` only on the brand dot and state dots. Status markers are 6px **squares**.
- `shadow-none`: no drop shadows anywhere. A running tree node gets an inset 2px amber top line instead.
- Layout: content column `min(100% - 128px, page-max)`, `100% - 40px` under 700px. Page intro is a two-column flex (title block left, summary right), stacking under 700px.

## Imagery and motion

- The background is a live **ink orbit**: a WebGPU fluid (holofx watertemple, "rgb cycle" palette) whose luminous trails circle the panels and flow beneath the translucent paper. Dark themes use light trails; light themes use coloured ink on paper. It pauses for reduced motion, for hidden tabs and in the 3D view, and the page must read fine without it.
- No photos, illustrations or decorative icons. Pictures in the record are data: charts, the 3D lab scene, the experiment constellation.
- Motion is small and functional: 0.12s colour transitions, a 0.96 press scale on buttons, counters that flip as samples land. Respect `prefers-reduced-motion`.

## States and interaction

- Hover: links and nav go from `record-muted` to `record-text`; ghost buttons turn `record-green` on `record-hover`; list rows fill `record-panel-surface`.
- Current/selected: `record-green` text (list names, queue item, constellation node border) or a 1px green underline (view switch). No filled selections.
- Focus: 1px solid `record-green` outline, offset 4px; fields swap their underline to green.
- Live connection: the topbar badge reads "live" in green with "updated just now"; stale or disconnected states drop to `record-muted`.

## Iconography

- There is no icon set. Meaning is carried by words, 6px square status markers, 4px round state dots, and the arrows `↔` and `→` in text.
- The **X mark** (`assets/Logos`) is used only as the favicon and touch icon. In the interface the brand is the `brand` wordmark with its green dot.

## Components

Topbar, PageIntro, Eyebrow, StatusBadge, Button, Field, Progress, Stats, ContestTable, RunList, Note, TreeNode, ViewSwitch, Queue, EventList. They are CSS-only: load `tokens.css` then `components/bundle.css` and use the `rec-*` classes shown in each component's preview.
