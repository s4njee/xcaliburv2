# M0 fractional-scaling check — results

Run 2026-11-22. The owner's KWin output is at scale 1 and must not be changed, and a nested
`kwin_wayland --scale 1.5` ignores the scale, so the check ran in a **nested labwc 0.20.2**
(wlroots 0.20.2) whose output was set to 1.5 through wlr-output-management by
`spike-set-scale 1.5 2100 1350` (this folder). Nested output: 2100×1350 physical, 1400×900
logical, `wp_fractional_scale_manager_v1` present.

**Verdict: passes.** xxplorer renders natively at 1.5×: gpui-pre handles
`wp_fractional_scale_v1::PreferredScale`, list rows are 48 px apart (32 × 1.5), and text, icons
and 1 px hairlines are crisp (`docs/screens/m0-shell-fractional-1.5x.png`). Client-side
decorations, shadow and rounding scale correctly.

Not covered: KWin's own fractional path (should match, same protocol) and 1.25×.

## Reproduce

```bash
cargo build --release -p xx-spikes && cargo build -p xxplorer
```

Then run `labwc -C <empty dir> -S <script>`, where the script runs
`spike-set-scale 1.5 2100 1350` and then `target/debug/xxplorer`.
