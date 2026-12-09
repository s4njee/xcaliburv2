# RunList

A selectable list of runs or experiments: id, a metadata line, status badges.

**Provide**: the run id as the name (exact, monospace-like ids in the sans face), one caption line joined with " · ", and badges.

- Rows separated by `record-rule`; hover fills `record-panel-surface`; the selected row's name turns `record-green` (`aria-current="true"`), with no fill or left bar.
- Above the list, a count caption in `record-label`: "31 of 31 runs".
