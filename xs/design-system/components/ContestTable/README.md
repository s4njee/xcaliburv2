# ContestTable

The comparison table: one row per scenario, one column per arm, a 4px bar above each time, a verdict at the end.

**Provide**: rows with a `th[scope=row]` (scenario kind in a `<span>`, then the corpus), cells with a `.rec-bar` whose `--bar` is the time as % of the slowest, the time in `<strong>`, the flags in `<code>`; mark the winner `data-fastest` and the reference arm `data-reference`.

- Winner's bar and time in `record-green`; others' bars `record-muted` at 60%. Reference column at 70% opacity.
- Verdicts are a status badge with a sentence: "xs-rs wins: 6% faster".
- Only hairline row rules; no zebra striping, no vertical lines. Under 640px rows stack with `data-label` captions.
