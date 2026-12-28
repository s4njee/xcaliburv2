# G1 session process results

2026-12-23. Keep a separate `xv` viewer process for each session. xxv passes commands and receives
events over the [v1 session pipe](../../../../tools/xv/docs/session-pipe.md). Video, input and sound
stay in the viewer process. Reopen the choice if the reference machines miss the targets in the
[xxv plan](../../plan.md#1-the-bar) or if G5 cannot place sessions in tabs efficiently.

## Session checks

- macOS 26.6.2 arm64 passed `just check` and `just test` for xxv and xv, with xv tests run serially.
  The dependency graph for xxv contains `xv-ctl` and has no viewer, server or Streetlight crate.
- The windowed fake-server smoke passed on macOS arm64 and Debian 13 arm64 under headless labwc
  0.8.3 and virtual KWin 6.3.6 in a Linux VM. xxv also passed strict Clippy and its tests on
  Linux arm64. The smoke checked pairing, joining with an invitation, view-only enforcement,
  first presentation, scaling, mode, mute, the connection panel, stats, the raise command,
  disconnect, pipe closure and reconnect after restarting the server.
- xxv itself launched a streaming session on both platforms. The fake server still reported that
  session after the launcher exited. On macOS the launcher displayed the connected state and live
  stats in its [Open sessions view](../../design/png/SessionLauncher-macos.png). An `xxv-core`
  test also verifies that it reports and reaps a viewer that exits unexpectedly.

## Timing

Three alternating plain/pipe pairs on each desktop used the same debug build of xv, a loopback
fake server, its repeated 128 × 72 H.264 sample and software decoding. The fake stream negotiates
1920 × 1080 at 60 Hz. Each run recorded 120 presented frames and zero reported transport losses.
The numbers are medians of the three runs per mode.

| Desktop and mode | Connect to first frame | Spawn to first-frame event | Receive to present p50 | Receive to present p95 | Mailbox overwrites |
|---|---:|---:|---:|---:|---:|
| macOS arm64, plain | 299.3 ms | — | 0.608 ms | 1.598 ms | 9 |
| macOS arm64, pipe | 314.5 ms | 358.6 ms | 0.639 ms | 1.798 ms | 9 |
| Linux arm64 VM, plain | 123.8 ms | — | 9.058 ms | 13.924 ms | 4 |
| Linux arm64 VM, pipe | 124.0 ms | 146.2 ms | 8.497 ms | 16.578 ms | 4 |

Receive to present measures from the viewer receiving an encoded frame to submitting its decoded
picture for presentation. A mailbox overwrite counts a decoded frame replaced before presentation.
Connect time starts when xv builds its viewer options. The spawn-to-event column measures from
starting xv to the test reading the event. Timing the GPUI Connect click remains open.

On macOS the median p95 increase was 0.200 ms, and the median startup increase was 15.2 ms.
The largest increase in a single Mac startup pair was 67.6 ms. On the Linux VM the median p95
increase was 2.654 ms. The Linux pipe p95s ranged from 9.652 to 36.593 ms, and the pipe had 12
mailbox overwrites in one run compared with 3 in the plain run. A separate Linux trial was slower
in both modes (48.536 and 60.598 ms p95, with 32 and 66 overwrites). The spread leaves the Linux
overhead unresolved. Streaming from a separate machine at 4K60 and 1440p120 on the reference
Linux, Mac and Windows desktops remains an acceptance check.

## Desktop integration

- **KDE Wayland.** The launcher and viewer advertise `dev.xxv.Xxv` to match the same desktop
  entry. xxv requests an xdg-activation token from its window for launch and raise. On KWin 6.3.6
  with two virtual outputs, KWin reported that ID for both windows and placed both on `Virtual-0`.
  Under KWin nested in labwc, a pointer click on the Open sessions row moved focus from xxv to the
  viewer at the default focus settings. These checks used KWin's scripting interface to read each
  window's ID and output and the active window before and after clicking. Launching from a secondary
  monitor, stricter focus settings and grouping in the Plasma task switcher remain open. GPUI keeps
  the input serial private. See the related [xxplorer activation spike](../../../../xxplorer/spikes/activation/RESULTS.md).
- **macOS.** The viewer window belongs to a different AppKit application process, so it cannot
  join xxv's Dock window list. Pipe-controlled viewers use AppKit's accessory activation policy
  to avoid a second Dock icon. Pick the viewer through the launcher's Open sessions list or its
  window on the desktop. The viewer continues to stream if xxv exits.

## Reproduce

Build xxv and xv separately. Run from `apps/xxv` with a desktop available. On Linux the smoke
works with `cargo build -p xv --no-default-features` in a private labwc desktop and a loopback-only
network namespace. Leave xv's default features on when building on macOS.

```bash
cargo build -p xxv
python3 spikes/session-process/verify.py ../../target/debug/xv
python3 spikes/session-process/verify.py ../../target/debug/xv --launcher ../../target/debug/xxv --repetitions 0
```

The script uses a temporary configuration and a fake server with local ephemeral ports. Pairing
and invitation PINs stay on private pipes. The optional launcher check verifies the session lasts
beyond xxv's exit. Run the timing comparison separately so the launcher check does not affect it.
