# M0 verification

## Build and tests

- The locked workspace builds with Rust 1.98.0 and the fetched local xc snapshot.
  A separate directory with no prior checkout or build output bootstrapped from
  exact mkit, xc, and xxplorer snapshots and built against the existing Cargo cache.
- Formatting and strict workspace Clippy pass. `cargo test --workspace --locked`
  passes 17 tests. `cargo tree -p xt-core` contains neither GPUI nor mkit.
- The headless runner passed real create → list → extract → test, a real
  conflict using Skip, and cancellation of an in-progress create within 250 ms.
  Tests also cover the scripted password round trip and RAR without the helper.

## Desktop and design

- Spectacle captured the empty window on an isolated KWin Wayland compositor at
  100% (1360 × 900 screenshot) and 150% (2040 × 1350). No server titlebar appears.
- Compared the frame and gallery with browser renders of the local design.
  `Main.dc.html` is a populated archive, so the comparison uses its existing
  chrome with the empty state specified in plan.md. The native window reserves
  10 px for resize/shadow instead of the artboard's 24 px presentation gutter.
- The gallery layout test checks the explicit heights and widths of the buttons,
  chips, sidebar row, dots, and progress bars, and the minimum stat card width.
  The keyboard test checks Tab and Shift-Tab, and a native Wayland Tab sequence
  was captured with the red focus ring visible. Asset tests check the toolbar
  and match the contents of every inline SVG in the seven artboards.
- Native input on isolated KWin sessions at 100% and 150% verified title dragging,
  resizing from all eight edges and corners, the 760 × 520 minimum, minimize,
  close, maximize and restore by button and double-click, and corner tiling.
  Restore returned to the exact pre-maximize size. The tiled and maximized
  captures show squared edges without the floating shadow.
- The CSS palette values are unchanged. The gallery uses the more legible
  muted text on Skip chips and a small dark backing on progress labels to
  preserve text contrast.

## Remaining exit check

No GitHub Actions result is available. The hosted workflow needs a published xc
revision containing `xc-core` before it can reproduce this build without a
local checkout. The workspace intentionally does not pin an unpublished
revision as a Git dependency.
