# Topbar

The page header: the wordmark with its green dot, the live connection badge, and one row of plain-text view links.

**Provide**: the lab name (`brand` style, sentence case, e.g. "xsync lab 2"), the view links as `<a>` in `.rec-nav` with `aria-current="page"` on the current one, and the connection badge plus an "updated …" caption in `.rec-topbar-end`.

- The dot before the brand is always `record-green`, 6px, round (`radius-dot`). It is the only logo in the chrome; the X mark is for favicons.
- Nav links are `record-muted` text with no underline, pill or background; the current one turns `record-text`. Gap `space-28`.
- The bar sits on `record-surface` with a single `record-rule` hairline below; no shadow. Width follows `page-max`.
- Don't add icons, buttons or a search field to the bar.
