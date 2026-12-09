# Spike D0.2: drawing a disk-usage treemap in GPUI — results

plan-ncdu.md §13 D0. Run 2026-12-01: release build, gpui-pre 0.3.5 on Vulkan (RADV), a
1600×1000 map. Headless costs from `--bench`; frame costs from the GPUI window on the private
headless labwc (`runs/`).

**Verdict: draw the treemap as one cushion-shaded image, and use GPUI quads only for overlays.**
The layout and hit-test are effectively free at any tree size; per-quad painting is not. On the
owner's 144 Hz KWin display the image path holds **144 fps with no dropped frames, including
while a new image is uploaded every 250 ms** (a live scan).

## Headless costs (`runs/bench-headless.md`)

Synthetic trees with heavy-tailed sizes (Pareto α 1.2), squarified layout with a 4×4 px minimum
tile (smaller items merge into their folder):

| Files | Nodes | Tiles drawn | Layout | Cushions, 1 thread (1× / 2×) | Cushions, 8 threads (1× / 2×) | Hit-test |
|---|---|---|---|---|---|---|
| 10 k | 12 k | 12 k | 0.5 ms | 33 / 129 ms | 6.3 / 20 ms | 0.04 µs |
| 100 k | 125 k | 25 k | 0.8 ms | 41 / 152 ms | 6.6 / 22 ms | 0.06 µs |
| 1 M | 1.25 M | 42 k | 1.9 ms | 43 / 159 ms | 6.7 / 25 ms | 0.08 µs |
| 5 M | 6.2 M | 45 k | 4.0 ms | 45 / 164 ms | 6.5 / 24 ms | 0.08 µs |

- **The minimum tile bounds the work by pixels, not files:** 5 M files still draw 45 k tiles,
  and layout stays under 5 ms (budget 30 ms).
- **Cushion rendering needs threads at 2×:** 160 ms on one thread, 24 ms in 8 horizontal bands
  (budget 40 ms). Bands write disjoint rows, need no locking, and produce byte-identical output
  (the bench asserts it).
- **Hit-testing** through a 16 px uniform grid: 0.08 µs, checked against brute force in a test.

## In GPUI (`runs/frames-headless-labwc.md`)

Time spent in the canvas's paint closure per frame (the window redraws every frame, with a hover
outline moving each frame):

| Phase | Tiles | Paint p50 (1×) | Paint p50 (2×) |
|---|---|---|---|
| quads-10000 | 10 k | 8.1 ms | 8.5 ms |
| quads-100000 | 100 k | 204 ms | 185 ms |
| quads-1000000 | 1 M | 897 ms | 3,368 ms |
| image (1 M files, 41 k tiles) | 1 image + 1 outline | 0.00 ms | 0.00 ms |

- **A quad costs about 1–2 µs to paint** (bounds snapping, content mask, scene insert). The
  41 k tiles of a real map would take ~35–80 ms per frame, and GPUI repaints the whole canvas on
  every hover, so quads can't draw the map. Budget them for overlays only: hover and selection
  outlines, the focus ring, and directory header strips (tens per frame).
- **The image costs nothing per frame** once uploaded: GPUI keeps it in its sprite atlas, keyed
  by the image id. A 3200×2000 image (2× of a 1600×1000 map) fits the atlas and draws sharp at
  device resolution (screenshots checked at 1× and 2×; `paint_image` reported no errors).
- **Frame intervals on the headless labwc don't mean much:** it composites in software
  (pixman), which held every phase to 21–27 fps.

## On the owner's display (`runs/frames-kwin-144hz.md`)

KWin Wayland, 2560×1440 @ 143.93 Hz, scale 1, a 1600×1000 window, window active:

| Phase | fps | Dropped (> 1.5 vsync) | Interval p50 / p99 | Paint p50 |
|---|---|---|---|---|
| image | 144.2 | 0 of 721 | 6.95 / 7.08 ms | 0.00 ms |
| updates (new image every 250 ms) | 144.2 | 0 of 721 | 6.95 / 7.10 ms | 0.00 ms; upload frames 0.38 ms |
| quads-10000 | 91.9 | 283 of 643 | 10.0 / 14.1 ms | 8.1 ms |

- **Uploading a full-window image costs under 1 ms of paint** and no frame: the 20 upload
  frames had intervals of 6.93–7.04 ms.
- **KWin throttles a window that isn't active** to about one frame every 35 ms. The first
  KWin runs were taken with another window active and looked like a 35 ms frame cost; the
  spike now reports the share of frames rendered while active. Any later frame-time check must
  keep the window active.

## Decisions for D1–D3 (and plan-ncdu.md §5.4)

1. **Rendering path:** `xx_du::treemap::render` shades the map into a BGRA buffer at device
   pixels on a background thread, in bands across `available_parallelism().min(8)` threads; the
   UI shows it with `paint_image` and draws overlays as quads. "Flat mode" is the same renderer
   with shading off, not GPUI quads.
2. **Each new image needs `window.drop_image` for the old one**, or the atlas grows by a
   full-window texture per re-layout (live scans re-lay out every 250 ms). D2 owns one image at
   a time.
3. **Hover and selection never re-render the image**: they're overlays. Only a scan update,
   zoom, resize or colour change does.
4. **Directory header strips** (names over folders) are drawn as GPUI text over the image, for
   at most the folders at least 80 px wide (dozens), within the overlay budget.

## Not measured

- **2× on a real display.** The owner's display runs at scale 1; 2× was checked only on the
  headless labwc (it renders and is sharp). The 2× image is four times the texture, still far
  inside what the upload above cost.
- **2× shading looks slightly lighter than 1×** in the screenshots; check the cushion
  coefficients' units when D3 tunes the look.

## Reproduce

```bash
cargo build --release -p xx-spikes --bin spike-du-treemap
target/release/spike-du-treemap --bench
target/release/spike-du-treemap --phases quads-10000,quads-100000,image,updates --secs 6
```

Keep the spike's window active while it runs (see the "active" column). `DRAW_SCALE` and
`IMG_SCALE` (both default 1) draw the image smaller or render it at lower resolution, for
profiling.
