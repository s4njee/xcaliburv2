# StatusBadge

A word in its state colour with a 6px square marker; no fill, no border.

**Provide**: one lowercase word ("live", "complete", "queued", "running", "invalid") and `data-status`.

- live / success → `record-green`; queued → `record-blue`; running → `record-amber`; danger → `status-danger`; neutral → `record-muted`.
- The marker is square (`radius-none`). The round 4px `.rec-dot` is only for an experiment's state line.
- The word carries the meaning; colour never stands alone. On light, `record-amber` text fails contrast: keep running badges to the dark theme or rely on the word.
