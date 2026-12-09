# Stats

Numbers set large and light: a single speed readout, or a row of labelled stats split by hairlines.

**Provide**: `dt` labels (uppercase via CSS) and `dd` values; the unit in a `<small>` after a readout.

- Readout uses `readout` (42px, -1.8px); stats use `stat` (23px, -0.7px). Weight 400 always; tabular numerals.
- An idle readout (`data-idle`) goes `record-muted`.
- Real numbers only — no decorative KPIs, deltas or icons.
