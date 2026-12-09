# GPUI frame times on the owner's KWin display

2026-12-01, KWin Wayland, DP-3 2560×1440 @ 143.93 Hz, scale 1, a 1600×1000 window, release build.
"active" is the share of frames rendered while the window was the active one.

## Window active (the valid measurement)

| phase | tiles | prepare | frames | fps | active | dropped (>1.5 vsync) | interval p50 | p95 | p99 | paint p50 | p95 | p99 |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| image | 41821 | 47 ms | 721 | 144.2 | 100% | 0 | 6.95 | 7.03 | 7.08 | 0.00 | 0.00 | 0.01 |
| updates | 41821 | 45 ms | 721 | 144.2 | 100% | 0 | 6.95 | 7.02 | 7.10 | 0.00 | 0.00 | 0.01 |

`updates`: 20 frames uploaded a new full-window image (one every 250 ms, the old one dropped
from the atlas). Upload-frame interval p50 6.93 ms, max 7.04 ms; paint p50 0.38 ms, max 0.92 ms.

## Quads (first run; activity not recorded yet)

| phase | tiles | frames | fps | dropped | interval p50 | p95 | p99 | paint p50 | p95 | p99 |
|---|---|---|---|---|---|---|---|---|---|---|
| quads-10000 | 10000 | 643 | 91.9 | 283 | 10.02 | 14.00 | 14.12 | 8.08 | 8.86 | 10.52 |
| quads-100000 | 100000 | 37 | 5.3 | 37 | 197.07 | 201.63 | 202.06 | 190.46 | 197.72 | 198.55 |

Paint-bound: 10 k quads already miss a 144 Hz frame.

## Window not active (KWin throttles it)

| phase | fps | active | dropped | interval p50 | paint p50 |
|---|---|---|---|---|---|
| image | 29.0 | 45% | 145 | 34.74 | 0.00 |
| updates | 28.8 | 0% | 144 | 34.73 | 0.00 |

When another window (here, the one running the spike) was active, KWin delivered frame
callbacks about every 35 ms. The first runs of this spike were taken that way and looked like a
35 ms cost per frame; the same binary, active, holds 144 Hz.
