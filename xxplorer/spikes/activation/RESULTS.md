# Spike 5: xdg-activation for launched apps — results

Plan §6.2, §9 M0. Run 2026-11-22: KWin 6.8.2 Wayland, focus-stealing prevention at the default
(Low; `FocusStealingPreventionLevel` not set in `~/.config/kwinrc`). Real clicks via uinput.

**Verdict: launched apps get focus on this host by every path, including no token at all.
Ship v1 with GPUI's token-carrying `open_url` for default-app opens and a side-connection token
for "Open with"; do not depend on KWin's lenient default.**

| Launch path | Token | Launched window got focus? |
|---|---|---|
| Spawn child process, no `XDG_ACTIVATION_TOKEN` | none | yes |
| Spawn child with a token requested on a **separate** Wayland connection (no surface, no serial) | yes | yes |
| `cx.open_url("file://…")` → xdg-open → Kate | GPUI's (surface + last click serial) | yes (our window lost activation) |
| `cx.open_with_system(path)` → xdg-open → Kate | **none** (`new_std_command("xdg-open")`) | yes |

## What the source says

- `open_url` / `reveal_path` on Wayland request a token bound to the mouse-focused window and
  its last pointer-press serial, then run xdg-open with `XDG_ACTIVATION_TOKEN`. If no window has
  mouse focus (keyboard-only Enter with the pointer elsewhere) they fall back to no token.
- `open_with_system` never requests a token.
- There is no public GPUI API to get a token for launching an arbitrary command.

## Decisions

1. Opening a file with its default app uses `cx.open_url(file://…)`. **Done** in
   `crates/xx-ui/src/shell.rs` (`open_entry`).
2. "Open with <app>" and launching `.desktop` entries (M1) request a token on a side Wayland
   connection (this spike's `side_connection_token`, ~30 lines) and pass it in the environment.
   KWin accepted it here. Not verified: whether stricter focus-stealing levels honour a token
   from a connection that has no focused surface. If not, patch gpui-pre to expose
   `Window::request_activation_token(cb)` (bound to the focused surface and latest serial) and
   upstream it.
3. Not tested, deliberately: changing the owner's KWin focus-stealing level. Re-run this spike
   at Medium/High in a throwaway session before 1.0.

## Reproduce

```bash
cargo build --release -p xx-spikes
```

```bash
target/release/spike-activation /path/to/file.txt
```

Click the four buttons; lines starting `RESULT` are printed to stdout.
