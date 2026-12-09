# xsv5 no-op benchmark — Sunday 2026-10-25 (clean, interleaved)

Run `20261025T120106Z`, started by `bench/after_fill.py`. Raw data: `20261025T120106Z-after-fill.log` and
`20261025T120106Z-{push-a,local-a,push-ac,local-ac}.json`.

## Context

- Corpus: the lab's real-congress, 216,518 files / 52,593 dirs (52,594 including the root; 269,111 entries).
- **push**: Mac `/Users/sanjee/benchmarks/xsbench.noindex/corpora/real-congress` → apollo
  `192.168.2.3:/home/sanjee/xsv5-bench/real-congress` over 10 GbE, ssh without compression or ControlMaster.
  **local**: the same source → `/Users/sanjee/xsv5-bench/real-congress` on the Mac.
- apollo runs Linux, so its side of a push always walks: there is no journal to replay there.
- rsync's default quick check compares mtimes at whole seconds; xsv5 does the same (`--mtime-res s`).
- Arms: rsync (Homebrew), xs-cpp `cc8288d4f08c` (`-j4`), xs-rs `ac1aeef00c80-rs`, `xsv5 --no-journal`
  (xsv5-walk), and xsv5. The order rotates in each block. There are 9 blocks per cell and block 0 is discarded as warm-up,
  leaving n = 8. Every sample was checked to be a real no-op.
- Lab isolation: the runner was busy until about 12:10Z (an FS1 sentinel run plus one queued run). The script waited
  for 5 minutes of continuous idleness and started at 12:15:36Z. Both trees matched the corpus (`rsync -ani --delete`
  printed nothing). The runner stayed idle through all four cells and the probe, so no cell aborted. Finished 12:35:02Z.
  The lab itself was not touched.

## Results (median [min, max] wall seconds, blocks 1–8)

### push -a

| arm | median | [min, max] | × rsync |
|---|---:|---|---:|
| rsync | 6.070 | [5.591, 6.287] | 1.000 |
| xs-cpp | 1.100 | [1.087, 1.238] | 0.181 |
| xs-rs | 1.026 | [1.003, 1.056] | 0.169 |
| xsv5-walk | 1.226 | [1.096, 1.297] | 0.202 |
| **xsv5** | **0.275** | [0.266, 0.552] | **0.045** |

### local -a

| arm | median | [min, max] | × rsync |
|---|---:|---|---:|
| rsync | 9.281 | [9.044, 10.348] | 1.000 |
| xs-cpp | 3.653 | [3.163, 4.113] | 0.394 |
| xs-rs | 2.308 | [2.186, 2.535] | 0.249 |
| xsv5-walk | 3.152 | [3.092, 3.380] | 0.340 |
| **xsv5** | **0.119** | [0.037, 0.536] | **0.013** |

### push -ac (⚠ xsv5 row contaminated; see below)

| arm | median | [min, max] | × rsync |
|---|---:|---|---:|
| rsync | 19.326 | [16.348, 19.904] | 1.000 |
| xs-cpp | 5.173 | [4.569, 6.830] | 0.268 |
| xs-rs | 1.168 | [1.150, 1.203] | 0.060 |
| xsv5-walk | 1.324 | [1.262, 1.457] | 0.068 |
| xsv5 | 1.301 | [0.382, 1.390] | 0.067 |

### local -ac (⚠ xsv5 row contaminated; see below)

| arm | median | [min, max] | × rsync |
|---|---:|---|---:|
| rsync | 28.401 | [27.330, 30.421] | 1.000 |
| xs-cpp | 14.648 | [13.012, 15.124] | 0.516 |
| xs-rs | 2.482 | [2.339, 2.677] | 0.087 |
| xsv5-walk | 3.353 | [3.250, 3.434] | 0.118 |
| xsv5 | 3.578 | [0.333, 3.791] | 0.126 |

## Problem: in the -ac cells, the xsv5-walk arm wipes xsv5's journal state

In both -ac cells, xsv5 did a full walk in 7 of 8 timed blocks, each time with
`reason="journal state missing or volume UUID changed"`. The one exception was block 4, which ran in journal-noop mode
(0.382 s push, 0.333 s local).

Cause: the index cache is keyed by root and compare options (`Store::for_root(&cache, &root, &opts)`,
`src/index.rs:840`), and `--no-journal` is not one of those options. With `-c`, the walk arm saves the index so it can
reuse content hashes (save ≈ 30–55 ms in its stats), and it saves the head with no journal state. The next xsv5 run
then finds no journal state and walks. Without `-c` the walk arm saves nothing (save = 0.0), so the -a cells are clean.

The rotation shows the effect. Block 4 is the only block where no xsv5-walk run comes between two xsv5 runs (block 3
runs xsv5-walk then xsv5; block 4 runs xsv5 first and xsv5-walk last).

So the xsv5 -ac medians above measure "walk + reuse cached hashes + re-init the journal", not the journal path. The only
clean journal-path -ac samples are block 4 (n = 1): **0.382 s push and 0.333 s local**. Those are consistent with the -a
cells: with cached ctime-keyed hashes, a no-op under `-c` costs the same as one without.

Fix options, not applied (only the report was asked for):
- In the prototype: put `no_journal` in the cache key, or have a `--no-journal` save keep the existing journal state
  (a walk that keeps the journal state is valid only if it took a fence).
- In the benchmark: give xsv5-walk its own `XSV5_CACHE`.

Then rerun the two -ac cells.

## xsv5 per-side breakdown (blocks 1–8, from `--stats`; ms, median [min, max])

| cell | side | mode | side total | journal replay | walk | merkle |
|---|---|---|---:|---:|---:|---:|
| push -a | Mac src | journal-noop ×8 | 94 [13, 514] | 94 [12, 513] | 0 | 0 |
| push -a | apollo dst | walk ×8 | 133 [130, 134] | — | 82 | 47 |
| local -a | Mac src | journal-noop ×8 | 112 [21, 515] | 110 [19, 513] | 0 | 0 |
| local -a | Mac dst | journal-noop ×8 | 112 [18, 515] | 110 [17, 513] | 0 | 0 |
| push -ac | Mac src | walk+init ×7, journal-noop ×1 | 1237 [219, 1327] | 14 [12, 217] | 1075 | 64 |
| push -ac | apollo dst | walk ×8 (hashes reused, 0 hashed) | 242 [238, 247] | — | 88 | 49 |
| local -ac | Mac src | walk+init ×7, journal-noop ×1 | 3369 [316, 3474] | 14 [13, 313] | 3107 | 104 |
| local -ac | Mac dst | walk+init ×7, journal-noop ×1 | 3514 [315, 3729] | 14 [13, 313] | 3331 | 65 |

What the breakdown shows:

- **The Mac's journal replay is bimodal: about 12–20 ms or about 170–515 ms.** In both cases zero events were in the
  tree. The slow cases are waiting for the fence event to come back through fseventsd, which depends on how much else
  is happening on the volume (see the probe below). This is all of xsv5's variance in the -a cells.
- **On push, the apollo walk (about 130 ms, 82 walk + 47 merkle) plus ssh setup sets the floor.** The client's
  "roots" time is about 229 ms whenever the Mac replay is fast. A Mac replay under about 230 ms is hidden behind
  apollo; the 470–514 ms ones are what produce the 0.51–0.55 s outliers.
- In the local cells both sides replay the same volume's history, so the two sides show identical replay times.
- For comparison, the Mac-side walk with no journal takes about 1.0–1.2 s for the real-congress source (APFS, 16
  threads), and about 3.0 s per side when both walks run at once on the Mac (local cell).

## Block 0 (warm-up, first xsv5 run since Friday)

| cell | rsync | xs-cpp | xs-rs | xsv5-walk | xsv5 |
|---|---:|---:|---:|---:|---:|
| push -a | 7.545 | 1.119 | 1.031 | 1.194 | 1.234 |
| local -a | 11.331 | 4.043 | 2.286 | 3.020 | 1.826 |
| push -ac | 28.722 | 5.417 | 1.156 | 5.683 | 1.401 |
| local -ac | 28.087 | 14.476 | 2.492 | 6.720 | 3.565 |

What xsv5 did in block 0:

- **push -a (the first run after the weekend):** Mac side `full-walk+journal-init`, 1172 ms (walk 1043, merkle 74,
  journal 13 for the fence), reason `journal state missing or volume UUID changed`. **The expected timed-out or slow
  replay did not happen: the saved head had no usable journal state, so there was nothing to replay.**
  - The reason string covers two cases: no journal state at all, or the FSEvents volume UUID changed (history reset or
    purged over the weekend). The log can't tell them apart, so whether a weekend-long replay is fast is still untested.
  - apollo walked (132 ms), as it always does.
- **local -a:** source `journal-noop`, 28 ms, because push-a had re-initialized it minutes earlier. The local
  destination had `no usable index` (first index of that tree with these options): full walk 1797 ms.
- **push -ac / local -ac:** full walk plus journal init on every Mac side, same reason. That is either Friday's state
  or the walk arm wiping it (above).
- **xsv5-walk -ac block 0** hashed every file once (216,518 hashed: 5.5 s push src, 6.6 s local dst). After that, all
  hashes were reused (0 hashed).

## Journal-cost probe (Mac, real-congress, lab idle)

```
wait=     0s volume_event_ids=        9 (9000000000/s) events_in_tree=0 replay=36.1ms
wait=     5s volume_event_ids=      380 (76/s) events_in_tree=0 replay=15.1ms
wait=    30s volume_event_ids=     4559 (152/s) events_in_tree=0 replay=206.1ms
wait=   120s volume_event_ids=    26002 (217/s) events_in_tree=0 replay=179.1ms
```

Even with the lab idle, the Mac volume produces about 75–220 FSEvents IDs per second outside the tree. The replay costs
15–36 ms after a few seconds, but about 180–210 ms once tens of thousands of IDs have accumulated (30–120 s). A replay
has to skip every event on the volume since the last run, not just the tree's. That matches the bimodal replay times
above.

## Against the Friday 2026-10-23 numbers (unclean, not interleaved)

| | Friday | Sunday clean (push -a median) |
|---|---|---|
| xsv5 warm push no-op | 0.28–0.29 s | 0.275 s [0.266, 0.552] |
| rsync (lab FS1 sentinels) | 7.05 / 5.44 s | 6.070 s |
| xs-c++ (FS1) | 1.36 / 1.20 s | 1.100 s |
| xs-rs (FS1) | 1.15 / 1.18 s | 1.026 s |

**The clean interleaved numbers confirm Friday's.** xsv5's warm push no-op is 0.275 s, against Friday's 0.28–0.29 s.
That is 22× faster than rsync and 3.7× faster than xs-rs, the fastest of the existing tools. rsync lands between the
two FS1 sentinels. xs-c++ and xs-rs come in about 10% faster than the sentinels; the ordering (xs-rs ≲ xs-c++ ≪ rsync)
is the same.

The Friday figure has one hidden caveat: about 1 run in 4 is 0.36–0.55 s, because of slow fence replays on a busy
volume.

## Other observations

- **xs-rs `-ac` costs about the same as its `-a` run (1.17 vs 1.03 s push, 2.48 vs 2.31 s local).** rsync takes 19–28 s
  for the same work and xs-cpp 5–15 s. So xs-rs is evidently not hashing all 216,518 files on each run. It may have a
  content-hash cache, or skip hashing in this case. That is worth checking before any `-ac` comparison is quoted.
- With `--stats`, the xsv5-walk -a arm (no journal, no saved index) is within 10–20% of xs-cpp and xs-rs on push. Most
  of xsv5's push advantage therefore comes from the journal, not the walk.
