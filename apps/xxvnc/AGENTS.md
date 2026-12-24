# xxvnc

A desktop app for xv, the suite's remote desktop, in Rust on GPUI with the look of xxplorer.

Read [plan.md](plan.md) §0 to §4, then work the current phase in §8. The screens in
[design/](design/README.md) are the source of truth for how it looks: match them and don't invent
chrome. Everything needed is in this repository; no chat history or claude.ai access is assumed.

- The app never links `xv`, `xv-server`, `xv-viewer` or any Streetlight crate. It talks to xv through
  the `xv` command's JSON output, the session pipe (G1.3) and `xv-ctl` (plan.md §3).
- Only the `xxvnc` crate may use GPUI, mkit or `crates/gui/blackbird`. `xxvnc-core` stays headless and tested.
- Every action in the app has a command that does the same. If xv has no such command, add it to
  xv first, with its tests and docs.
- PINs and keys never go into arguments, logs or debug output. Pair through `xv-ctl` or the pipe.
- Colours, sizes and fonts come from the kit's palette, never from literals.
- Changing xv means testing xv: `just check` and `just test` in `tools/xv/`.
- Keep story IDs. When a story is done, mark it with the date, what was checked and on which
  platform. Record decisions in plan.md §10.
- Before claiming done: formatting, clippy with `-D warnings`, the tests, and a screenshot of each
  screen you changed next to its file in `design/png/`. Say what you could not check.
