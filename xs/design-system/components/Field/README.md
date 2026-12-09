# Field

Text inputs and selects drawn as a single underline on transparent ground.

**Provide**: a `.rec-label` (10px, `record-label`) wrapping the control, or a placeholder that names the fields searched ("Filter: experiment, arm, corpus").

- Only a bottom `record-rule` hairline; on focus it turns `record-green` with a 1px green shadow.
- Placeholder in `record-label`. Min height 34px, padding 8px 2px.
- The hairline alone is low contrast (1.3:1): always pair the field with a visible label or placeholder.
