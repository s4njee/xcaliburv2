# Spike 4: 100k entries + live inserts — results

Plan §9 M0, §8.1 budgets. Run 2026-11-22: KWin 6.8.2 Wayland, 2560×1440@**144 Hz**, scale 1,
gpui-pre 0.3.5, release build, 1280×800 window, Vulkan (RADV).

**Verdict: passes.** A `uniform_list` holds the monitor's 144 Hz with 100k entries while scrolling
3 rows per frame and merging 200 new entries every 12 frames, in both list and icon-grid layouts.

| Phase (8 s each, first second discarded) | fps | p50 | p95 | p99 | max | frames > 1.5× vsync |
|---|---|---|---|---|---|---|
| List — the real `xx_ui::shell::Shell` view | 143.9 | 6.95 ms | 7.25 ms | 7.27 ms | 7.43 ms | 0 |
| Icon grid — rows of 112 px tiles in a `uniform_list` | 143.9 | 6.95 ms | 7.24 ms | 7.27 ms | 7.41 ms | 0 |
| Both, no inserts (control) | 143.9 | 6.95 ms | 7.23 ms | 7.27 ms | 7.39 ms | 0 |

Frame interval = time between successive `render` calls with `request_animation_frame` each frame.

## Finding that changed the code

The first run inserted new entries one at a time (`binary_search` + `Vec::insert`):
**exactly 1 frame in 12 dropped** (p99 14.4 ms list / 20.9 ms grid, 8.3% over budget) — the
insert frames. 200 inserts into a 100k `Vec` move ~2 GB of memory. Replaced with
`xx_core::fs::merge_sorted` (sort the batch, one linear merge): zero drops. Rule for M1's model:
**apply watcher batches as merges, never per-entry inserts.**

## Model costs (off the UI thread in M1)

| Operation | Time |
|---|---|
| Natural sort of 100k entries (`xx_core::fs::sort_entries`) | 134–142 ms |
| `xx_core::fs::list_dir` of 100k empty files on tmpfs (read_dir + stat + sort) | 140–146 ms |
| Generate 100k synthetic `Entry`s | ~16 ms |

So the §8.1 budget "100k folder: first paint < 100 ms" is **not** met by the M0 synchronous
listing (~145 ms before anything paints). M1's streaming listing (first chunk painted while the
rest loads, plan §4.3) is required, not optional. "Fully sorted < 800 ms" has plenty of headroom.

## mkit `DataTable` is not usable for the file list

`mkit::data_table::DataTable` at the pinned rev builds one `div` per row every frame (no
`uniform_list`; `crates/mkit/src/generated/data_table.rs`, `for (ri, row) in self.rows.iter()`),
and rows are `Vec<String>` cells. It can't virtualize 100k rows. The list view stays a custom
`uniform_list` (as in `Shell`). Upstream issue to file against mkit: virtualize DataTable.

## Reproduce

```bash
cargo build --release -p xx-spikes && target/release/spike-big-list
```

`NO_INSERT=1` disables inserts; `REFRESH_HZ=60` changes the drop threshold; `--list-dir DIR`
times the listing.
