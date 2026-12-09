# TreeNode

A square box for one step in an experiment's decision tree, coloured by state.

**Provide**: a title ("P2 · receiver ceiling"), a state badge, an optional progress line, one sentence.

- queued → `record-blue` border; running → `record-amber` border with a 2px inset top line; decided → title in `record-green`; idle → `record-rule`.
- Ground is `record-surface`; padding 15px; `radius-none`.
