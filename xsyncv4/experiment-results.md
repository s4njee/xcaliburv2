# Experiment results

The latest finished block of each experiment, newest first, kept up to date by the dashboard server
(`benchmarks/dashboard/server/block-summary.mjs`) as blocks finish. The tables are the measurement;
the sentences above them are a summary written by Claude from those numbers alone.

## LC2-psample-local-workers

*neo-ssd · run 20261018T215450Z · block 1 (attempt 0) · real-psample, fresh, neo→neo-ssd, cold cache · 2026-10-19 00:00 UTC*

**Question:** With four cores and one USB drive, does xs copy psample to the T5 faster with 1, 2, 8 or 16 workers than with its default 4?

**Latest block:** In this block, xs with 16 workers was fastest at 203.1 s versus 220.5 s for the default 4-worker control, a speed of 1.09x, while 1 worker was slowest at 0.79x and 2 and 8 workers were within about 2% of control. Across the cell's two blocks so far, 16 workers averages 0.91x, 2 workers 1.05x, 8 workers 1.04x and 1 worker 0.84x, so this block's 16-worker win runs against the earlier trend. With so few blocks, no worker count has clearly beaten the default of 4, and the question remains open.

*Summary by Claude Sonnet 5.5, written from the numbers below.*

| Arm | Time (durable_s) | Gb/s | Files/s | Speed vs control |
|---|---|---|---|---|
| xs (control) | 220.5 s | 0.764 | 3,225 | 1× |
| xs-j1 | 280.5 s | 0.6 | 2,535 | 0.79× |
| xs-j2 | 224.1 s | 0.751 | 3,173 | 0.98× |
| xs-j8 | 218.5 s | 0.771 | 3,255 | 1.01× |
| xs-j16 | 203.1 s | 0.829 | 3,501 | 1.09× |

**So far in this cell:** xs-j1 0.84× over 2 blocks; xs-j16 0.91× over 2 blocks; xs-j2 1.05× over 2 blocks; xs-j8 1.04× over 2 blocks.

## S3-mac-mars-sentinel

*mac · run 20261018T144634Z · block 1 (attempt 0) · mixed-bimodal, noop, mars→mac · 2026-10-18 22:18 UTC*

**Question:** Between the Mac and mars at 10 GbE, has anything drifted? Does xs still match itself, and xs against rsync stay put?

**Latest block:** In this block the control xs was fastest at 0.395 s; the repeat xs run ("again") reached 0.95x and rsync 0.78x, so rsync was about 22% slower. Across the cell so far, again stands at 1.05x and rsync at 0.88x, but each rests on only two blocks, so the evidence is thin. Nothing here suggests drift yet: xs matches itself within about 5% and rsync still trails.

*Summary by Claude Sonnet 5.5, written from the numbers below.*

| Arm | Time (wall_s) | Gb/s | Files/s | Speed vs control |
|---|---|---|---|---|
| xs (control) | 395 ms | 28.254 | 50,630 | 1× |
| again | 415 ms | 26.904 | 48,211 | 0.95× |
| rsync | 509 ms | 21.947 | 39,329 | 0.78× |

**So far in this cell:** again 1.05× over 2 blocks; rsync 0.88× over 2 blocks.

## E6b-mac-mars-receiver-defaults

*mac · run 20261018T144630Z · block 11 (attempt 0) · small-deep, noop, mars→mac · 2026-10-18 22:00 UTC*

**Question:** Does capping the receiver at four workers, and reaping the peer sooner, make xs faster than its parent anywhere and slower nowhere, between the Mac and mars?

**Latest block:** In block 11 on small-deep, noop, mars→mac, rsync was fastest at 1.74x the xs control (5.5 s against 9.6 s), while xs-recv4 was essentially level at 1.01x. Across 12 blocks, rsync averages 1.87x and xs-recv4 0.99x, so rsync's lead is consistent and recv4 shows no gain here. For the question, recv4 is neither faster nor slower than xs in this cell, which fits "slower nowhere" but not "faster anywhere."

*Summary by Claude Sonnet 5.5, written from the numbers below.*

| Arm | Time (wall_s) | Gb/s | Files/s | Speed vs control |
|---|---|---|---|---|
| xs (control) | 9.63 s | 0.265 | 10,389 | 1× |
| xs-recv4 | 9.54 s | 0.268 | 10,480 | 1.01× |
| rsync | 5.54 s | 0.461 | 18,044 | 1.74× |

**So far in this cell:** rsync 1.87× over 12 blocks; xs-recv4 0.99× over 12 blocks.

## LC1-psample-local-baseline

*neo-ssd · run 20261018T184002Z · block 2 (attempt 0) · real-psample, fresh, neo→neo-ssd, cold cache · 2026-10-18 20:57 UTC*

**Question:** On a first backup of psample from the Pi's NVMe to a Samsung T5, with nothing cached, how much faster is xs -aH than rsync -aH, cp -a and cp -r, and how close does any tool come to one tar stream?

**Latest block:** In block 2, the control rsync was fastest at 209.8 s; xs ran at 0.90x, cp-r 0.88x, cp-a 0.84x and tar 0.80x, so every other arm was slower. Across three blocks, xs and cp-r sit at 0.88x, cp-a at 0.86x and tar at 0.81x, which is still thin evidence. So far xs is not faster than rsync here, and no tool comes close to tar, which is the slowest.

*Summary by Claude Sonnet 5.5, written from the numbers below.*

| Arm | Time (durable_s) | Gb/s | Files/s | Speed vs control |
|---|---|---|---|---|
| rsync (control) | 209.8 s | 0.802 | 3,389 | 1× |
| xs | 233.8 s | 0.72 | 3,041 | 0.90× |
| cp-a | 249.0 s | 0.676 | 2,856 | 0.84× |
| cp-r | 238.6 s | 0.706 | 2,981 | 0.88× |
| tar | 263.7 s | 0.638 | 2,697 | 0.80× |

**So far in this cell:** cp-a 0.86× over 3 blocks; cp-r 0.88× over 3 blocks; tar 0.81× over 3 blocks; xs 0.88× over 3 blocks.

## MA6-mac-mars-shapes-confirm

*mac · run 20261018T135930Z · block 11 (attempt 0) · real-congress, fresh, mars→mac · 2026-10-18 15:30 UTC*

**Latest block:** In block 11 of the real-congress fresh mars→mac cell, xs finished in 49.0 seconds against rsync's 81.3, a speed of 1.66x, so about 66% faster than the control. Across 12 blocks in this cell, xs stands at 1.67x versus rsync, so this block sits right on the running figure. That is a reasonably well-supported picture, though no experiment question was specified to tie it to.

*Summary by Claude Sonnet 5.5, written from the numbers below.*

| Arm | Time (wall_s) | Gb/s | Files/s | Speed vs control |
|---|---|---|---|---|
| rsync (control) | 81.3 s | 0.114 | 2,663 | 1× |
| xs | 49.0 s | 0.189 | 4,416 | 1.66× |

**So far in this cell:** xs 1.67× over 12 blocks.

## MA6-mac-mars-shapes

*mac · run 20261018T075636Z · block 3 (attempt 0) · large-text, fresh, mac→mars · 2026-10-18 13:57 UTC*

**Question:** Does the mac/mars tool ranking hold on a small compressible tree and a large one?

**Latest block:** In block 3 on large-text (fresh, mac→mars), xs finished in 10.2 s against rsync's 22.3 s, making it 2.18x as fast, or about 118% faster. Across this cell xs averages 2.42x over rsync, resting on 4 blocks, so the lead looks consistent, though the sample is still small. For the question of whether the ranking holds on a large compressible tree, this supports it, but the small-tree result is not shown here.

*Summary by Claude Sonnet 5.5, written from the numbers below.*

| Arm | Time (wall_s) | Gb/s | Files/s | Speed vs control |
|---|---|---|---|---|
| rsync (control) | 22.3 s | 3.075 | 0 | 1× |
| xs | 10.2 s | 6.708 | 1 | 2.18× |

**So far in this cell:** xs 2.42× over 4 blocks.

## MA3-psample-confirm

*mac · run 20261018T045434Z · block 11 (attempt 0) · real-psample, fresh, mac→mars · 2026-10-18 12:59 UTC*

**Latest block:** In block 11, xs finished in 109 seconds against rsync's 235, making it 2.15x as fast, or about 115% faster. That is well below xs's cumulative 3.89x against rsync in this cell, which rests on 12 blocks, so this block pulled toward a smaller edge, though xs still won clearly. No experiment question was given, so I draw no conclusion beyond this cell.

*Summary by Claude Sonnet 5.5, written from the numbers below.*

| Arm | Time (wall_s) | Gb/s | Files/s | Speed vs control |
|---|---|---|---|---|
| rsync (control) | 234.9 s | 0.717 | 3,028 | 1× |
| xs | 109.4 s | 1.54 | 6,503 | 2.15× |

**So far in this cell:** xs 3.89× over 12 blocks.

## MA4-psample-incremental

*mac · run 20261018T032414Z · block 3 (attempt 0) · real-psample, update-1pct, mars→mac · 2026-10-18 07:39 UTC*

**Question:** On the psample tree, does xs re-sync faster than rsync -aH at a warm no-op and after 1% of the files change, each way?

**Latest block:** In this block, rsync was fastest at 48.6 s, while xs took 57.6 s, giving xs a speed of 0.84x, about 16% slower than the control. Across 4 blocks for this cell, xs averages 0.77x against rsync, so it has been consistently slower here. For the question, this points to xs not re-syncing faster than rsync -aH after a 1% change in the mars→mac direction, though the other direction and the no-op case are not covered by this block.

*Summary by Claude Sonnet 5.5, written from the numbers below.*

| Arm | Time (wall_s) | Gb/s | Files/s | Speed vs control |
|---|---|---|---|---|
| rsync (control) | 48.6 s | 0.014 | 14,634 | 1× |
| xs | 57.6 s | 0.012 | 12,354 | 0.84× |

**So far in this cell:** xs 0.77× over 4 blocks.

## MA3-psample-bidir

*mac · run 20261018T023003Z · block 3 (attempt 0) · real-psample, fresh, mars→mac · 2026-10-18 04:35 UTC*

**Question:** How fast can the 20 GB psample tree be copied between the Mac and mars, each way, and is xs faster than rsync -aH or rsync -aHz?

**Latest block:** In block 3 of the mars→mac cell, xs finished in 292 s against rsync's 407 s, making it 1.40x as fast (about 0.58 vs 0.41 Gbps). Across four blocks in this cell, xs averages 1.28x the control's speed, which is still a modest sample. This points toward xs being faster than plain rsync -aH in this direction, but the data shown here don't cover rsync -aHz or the Mac-to-mars direction.

*Summary by Claude Sonnet 5.5, written from the numbers below.*

| Arm | Time (wall_s) | Gb/s | Files/s | Speed vs control |
|---|---|---|---|---|
| rsync (control) | 407.3 s | 0.413 | 1,746 | 1× |
| xs | 291.9 s | 0.577 | 2,436 | 1.40× |

**So far in this cell:** xs 1.28× over 4 blocks.

## IB1-incremental-map

*neo · run 20261017T230819Z · block 1 (attempt 0) · real-congress, update-10pct, neo→freya · 2026-10-17 23:41 UTC*

**Question:** At 0.1%, 1%, and 10% changed files, what limits incremental backups: scanning, reusing old data, or transferring changes?

**Latest block:** In this block the control xs-z was fastest at 1.95 s; xs-z-whole was slightly slower at 0.96x (2.03 s), and rsync-z was much slower at 0.29x (6.73 s). The running picture for this cell rests on only two blocks, so it is still thin: rsync-z at 0.30x and xs-z-whole at 1.00x against the control. For the 10% changed-files question, this suggests the tool matters more than whole-file versus incremental transfer here, but two blocks cannot settle it.

*Summary by Claude Sonnet 5.5, written from the numbers below.*

| Arm | Time (durable_s) | Gb/s | Files/s | Speed vs control |
|---|---|---|---|---|
| xs-z (control) | 1.95 s | 0.476 | 111,192 | 1× |
| rsync-z | 6.73 s | 0.138 | 32,165 | 0.29× |
| xs-z-whole | 2.03 s | 0.457 | 106,800 | 0.96× |

**So far in this cell:** rsync-z 0.30× over 2 blocks; xs-z-whole 1.00× over 2 blocks.

## IB0-incremental-smoke

*neo · run 20261017T230619Z · block 0 (attempt 0) · tiny-one, update-1pct, freya→neo · 2026-10-17 23:07 UTC*

**Question:** Do all incremental-backup arms restore deliberately stale files correctly in both directions?

**Latest block:** No arm beat the control in this block: xs-z, the control, was fastest at 0.189 s, while xs-z-whole ran at 0.95x (0.198 s) and rsync-z at 0.91x (0.209 s). The running ratios for this cell match these figures because they rest on only one block, so the evidence is very thin. All three arms were valid, but this timing says nothing yet about whether stale files were restored correctly in both directions.

*Summary by Claude Sonnet 5.5, written from the numbers below.*

| Arm | Time (durable_s) | Gb/s | Files/s | Speed vs control |
|---|---|---|---|---|
| xs-z (control) | 189 ms | 0 | 5 | 1× |
| rsync-z | 209 ms | 0 | 5 | 0.91× |
| xs-z-whole | 198 ms | 0 | 5 | 0.95× |

**So far in this cell:** rsync-z 0.91× over 1 block; xs-z-whole 0.95× over 1 block.

## F1a-lan-replicate

*neo · run 20261017T224604Z · block 0 (attempt 0) · real-congress, fresh, neo→freya · 2026-10-17 23:05 UTC*

**Latest block:** In this block the control xs-z was fastest at 8.84 s; xs-z-best ran at 0.97x (9.08 s) and rsync-z at 0.32x (27.9 s), about three times slower. The running picture for this cell rests on just one block, this one, so the 0.97x and 0.32x ratios are still thin evidence. No question was set for this experiment, so there is nothing further to connect it to.

*Summary by Claude Sonnet 5.5, written from the numbers below.*

| Arm | Time (durable_s) | Gb/s | Files/s | Speed vs control |
|---|---|---|---|---|
| xs-z (control) | 8.84 s | 1.049 | 24,484 | 1× |
| xs-z-best | 9.08 s | 1.021 | 23,843 | 0.97× |
| rsync-z | 27.9 s | 0.332 | 7,758 | 0.32× |

**So far in this cell:** rsync-z 0.32× over 1 block; xs-z-best 0.97× over 1 block.

## S0-sentinel

*neo · run 20261014T020730Z · block 2 (attempt 0) · small-flat, noop, neo→freya · 2026-10-17 22:14 UTC*

**Question:** Has anything drifted? Do xs and rsync still compare as they did in the baseline, and does each still match itself?

**Latest block:** In block 2, xs was fastest at 0.249 s; the repeat xs run ("again") was about 4% slower (0.96x) and rsync was far behind at 0.41x, taking 0.614 s. Across three blocks in this cell, again averages 0.99x and rsync 0.37x, so rsync looks a bit slower than in this block, though three blocks is still a small sample. For the drift question, xs matches itself closely and rsync's gap to xs remains large, with no sign of change yet.

*Summary by Claude Sonnet 5.5, written from the numbers below.*

| Arm | Time (wall_s) | Gb/s | Files/s | Speed vs control |
|---|---|---|---|---|
| xs (control) | 249 ms | 10.246 | 401,203 | 1× |
| again | 259 ms | 9.875 | 386,687 | 0.96× |
| rsync | 614 ms | 4.159 | 162,850 | 0.41× |

**So far in this cell:** again 0.99× over 3 blocks; rsync 0.37× over 3 blocks.

## D10-lan-noop-best

*neo · run 20261017T174642Z · block 7 (attempt 0) · small-flat, noop, neo→freya · 2026-10-17 20:24 UTC*

**Latest block:** In block 7 the control xs was fastest at 0.232 s; xs-best took 0.257 s (0.90x) and rsync 0.571 s (0.41x). Across 8 blocks in this cell, xs-best averages 0.93x and rsync 0.41x, so the pattern is consistent: neither beat the control. No question was set for this experiment, so this bears on nothing beyond the cell itself.

*Summary by Claude Sonnet 5.5, written from the numbers below.*

| Arm | Time (durable_s) | Gb/s | Files/s | Speed vs control |
|---|---|---|---|---|
| xs (control) | 232 ms | 10.988 | 430,252 | 1× |
| xs-best | 257 ms | 9.923 | 388,546 | 0.90× |
| rsync | 571 ms | 4.475 | 175,213 | 0.41× |

**So far in this cell:** rsync 0.41× over 8 blocks; xs-best 0.93× over 8 blocks.

## N1g-compress-cost

*neo · run 20261017T185524Z · block 7 (attempt 0) · large-mixed, fresh, neo→freya · 2026-10-17 19:39 UTC*

**Question:** On a tree that will not compress, does xs -z cost time against xs -a on gigabit?

**Latest block:** In block 7 all three arms finished within 0.07 seconds of each other: xs took 77.30 s, xs-z 77.31 s and xs-z1 77.37 s, so none was meaningfully faster than the control (all about 1.00x). The running ratios for xs-z and xs-z1 are also about 1.00x, resting on 8 blocks each. For this tree on gigabit, that suggests compression costs essentially no time, though this is one cell and one direction.

*Summary by Claude Sonnet 5.5, written from the numbers below.*

| Arm | Time (durable_s) | Gb/s | Files/s | Speed vs control |
|---|---|---|---|---|
| xs (control) | 77.3 s | 0.928 | 0 | 1× |
| xs-z | 77.3 s | 0.928 | 0 | 1.00× |
| xs-z1 | 77.4 s | 0.927 | 0 | 1.00× |

**So far in this cell:** xs-z 1.00× over 8 blocks; xs-z1 1.00× over 8 blocks.

## D9-lan-best-default

*neo · run 20261017T162644Z · block 7 (attempt 0) · mixed-bimodal, fresh, neo→freya · 2026-10-17 17:45 UTC*

**Latest block:** In block 7, rsync was fastest at 12.24 s against 12.72 s for the xs control, a speed of 1.04x, about 4% faster. xs-best was essentially level at 0.99x. Across 8 blocks in this cell the cumulative ratios match this block: rsync 1.04x and xs-best 0.99x, so the small rsync edge has held up. No question was set for this experiment, so there is nothing further to tie it to.

*Summary by Claude Sonnet 5.5, written from the numbers below.*

| Arm | Time (durable_s) | Gb/s | Files/s | Speed vs control |
|---|---|---|---|---|
| xs (control) | 12.7 s | 0.877 | 1,572 | 1× |
| xs-best | 12.8 s | 0.87 | 1,558 | 0.99× |
| rsync | 12.2 s | 0.912 | 1,634 | 1.04× |

**So far in this cell:** rsync 1.04× over 8 blocks; xs-best 0.99× over 8 blocks.

## D3-pi-send-small

*neo · run 20261017T002741Z · block 2 (attempt 0) · small-deep, fresh, neo→freya · 2026-10-17 17:09 UTC*

**Latest block:** In block 2, xs-best was fastest at 1.01x the control xs-z-best (6.70s vs 6.76s), effectively a tie, while send3 was slowest at 0.93x and batch256 reached 0.96x. Across three blocks in this cell, xs-best stands at 1.02x, batch256 and coalesce1m at 0.99x, and send3 at 0.95x. No arm shows a clear gain over the control, and no question was set for this experiment, so nothing is tested beyond that.

*Summary by Claude Sonnet 5.5, written from the numbers below.*

| Arm | Time (durable_s) | Gb/s | Files/s | Speed vs control |
|---|---|---|---|---|
| xs-z-best (control) | 6.76 s | 0.378 | 14,802 | 1× |
| xs-best | 6.70 s | 0.381 | 14,926 | 1.01× |
| send3 | 7.24 s | 0.353 | 13,813 | 0.93× |
| batch256 | 7.03 s | 0.364 | 14,235 | 0.96× |
| coalesce1m | 6.75 s | 0.379 | 14,825 | 1.00× |

**So far in this cell:** batch256 0.99× over 3 blocks; coalesce1m 0.99× over 3 blocks; send3 0.95× over 3 blocks; xs-best 1.02× over 3 blocks.

## Z3-1g-compress

*neo · run 20261017T161616Z · block 0 (attempt 0) · large-text, fresh, neo→freya · 2026-10-17 16:34 UTC*

**Question:** On a gigabit link, can xs with compression deliver text-like data faster than the link itself, even when the Pi sends it?

**Latest block:** In this block, xs-z was fastest at 36.4 s versus 73.9 s for the plain xs control, a speed of 2.03x, with xs-z1 close behind at 1.96x. xs-z3 was much slower at 0.36x, and rsync-z at 0.62x, while plain rsync matched the control at 1.00x. Every ratio rests on a single block, so the evidence is thin; still, xs-z reached 1.89 Gbps on a gigabit link, which hints the answer is yes for this cell, but one block can't confirm it.

*Summary by Claude Sonnet 5.5, written from the numbers below.*

| Arm | Time (durable_s) | Gb/s | Files/s | Speed vs control |
|---|---|---|---|---|
| xs (control) | 73.9 s | 0.929 | 0 | 1× |
| xs-z | 36.4 s | 1.888 | 0 | 2.03× |
| xs-z1 | 37.8 s | 1.819 | 0 | 1.96× |
| xs-z3 | 207.6 s | 0.331 | 0 | 0.36× |
| rsync | 73.9 s | 0.93 | 0 | 1.00× |
| rsync-z | 118.9 s | 0.578 | 0 | 0.62× |

**So far in this cell:** rsync 1.00× over 1 block; rsync-z 0.62× over 1 block; xs-z 2.03× over 1 block; xs-z1 1.96× over 1 block; xs-z3 0.36× over 1 block.

## NE1-wire-or-pi

*neo · run 20261017T153637Z · block 5 (attempt 0) · mixed-bimodal, fresh, freya→neo · 2026-10-17 16:25 UTC*

**Question:** On the gigabit wire between the Pi and freya, how much of the link do xs and rsync use on large and mixed trees, each way?

**Latest block:** In block 5, xs (the control) finished the mixed-bimodal freya→neo copy in 12.79 s at 0.873 Gbps, while rsync took 12.86 s at 0.868 Gbps, a speed of 0.99x, so the two are effectively tied. The running picture for this cell rests on a single block, with rsync at 0.99x, so the evidence is thin. Both tools use roughly 87% of the gigabit link in this direction, but one block cannot settle the question.

*Summary by Claude Sonnet 5.5, written from the numbers below.*

| Arm | Time (durable_s) | Gb/s | Files/s | Speed vs control |
|---|---|---|---|---|
| xs (control) | 12.8 s | 0.873 | 1,564 | 1× |
| rsync | 12.9 s | 0.868 | 1,555 | 0.99× |

**So far in this cell:** rsync 0.99× over 1 block.

## MA1-mac-noop

*mac · run 20261017T160919Z · block 0 (attempt 0) · real-congress, noop, mac→mars · 2026-10-17 16:12 UTC*

**Question:** On a warm no-op, is xs slower than rsync pushing from the Mac to mars, and faster pulling?

**Latest block:** In this block, xs finished the warm no-op push from the Mac to mars in 1.44 seconds against rsync's 9.98, which is 6.93x the control's speed. The running picture for this cell is that same 6.93x, resting on only one block, so the evidence is still thin. On the question, xs was not slower than rsync when pushing here, but the pull direction has not been tested in this block.

*Summary by Claude Sonnet 5.5, written from the numbers below.*

| Arm | Time (durable_s) | Gb/s | Files/s | Speed vs control |
|---|---|---|---|---|
| rsync (control) | 9.98 s | 0.929 | 21,689 | 1× |
| xs | 1.44 s | 6.436 | 150,276 | 6.93× |

**So far in this cell:** xs 6.93× over 1 block.

## G3-10g-small-push

*mac · run 20261017T133652Z · block 1 (attempt 0) · small-deep, fresh, freya→mac · 2026-10-17 15:11 UTC*

**Latest block:** In this block, coalesce1m was fastest at 38.4 s against the control xs-best's 41.5 s, a speed of 1.08x, with all-three close behind at 1.07x and the other arms at 1.05x to 1.06x. The running picture for this cell rests on only two blocks, so it is still thin: coalesce1m is at 1.03x, all-three at 1.04x, batch256 at 1.00x, and scan-all at 0.99x. No question was set for this experiment, and gaps this small, at most 8%, do not yet separate any arm from the control.

*Summary by Claude Sonnet 5.5, written from the numbers below.*

| Arm | Time (durable_s) | Gb/s | Files/s | Speed vs control |
|---|---|---|---|---|
| xs-best (control) | 41.5 s | 0.062 | 2,409 | 1× |
| batch256 | 39.7 s | 0.064 | 2,522 | 1.05× |
| scan-all | 39.3 s | 0.065 | 2,545 | 1.06× |
| coalesce1m | 38.4 s | 0.067 | 2,605 | 1.08× |
| all-three | 38.7 s | 0.066 | 2,582 | 1.07× |
| z1-best | 39.7 s | 0.064 | 2,522 | 1.05× |

**So far in this cell:** all-three 1.04× over 2 blocks; batch256 1.00× over 2 blocks; coalesce1m 1.03× over 2 blocks; scan-all 0.99× over 2 blocks; z1-best 1.03× over 2 blocks.

## H4-pair-pi-receive

*mars · run 20261017T130118Z · block 1 (attempt 0) · small-flat, fresh, mars→neo · 2026-10-17 15:08 UTC*

**Latest block:** In this block, recv2 was fastest at 3.48 s against the control's 3.58 s, a speed of 1.03x, while recv1 and xs-best were slowest at 0.96x and coalesce1m matched the control at 1.00x. The running picture rests on only two blocks per arm, so it is thin: recv2 is at 1.02x, coalesce1m 0.99x, xs-best 0.97x and recv1 0.95x. No question is specified for this experiment, and recv2's small edge is within the range of ordinary variation at this sample size.

*Summary by Claude Sonnet 5.5, written from the numbers below.*

| Arm | Time (durable_s) | Gb/s | Files/s | Speed vs control |
|---|---|---|---|---|
| xs-z-best (control) | 3.58 s | 0.712 | 27,898 | 1× |
| recv1 | 3.72 s | 0.686 | 26,862 | 0.96× |
| recv2 | 3.48 s | 0.734 | 28,740 | 1.03× |
| coalesce1m | 3.59 s | 0.711 | 27,824 | 1.00× |
| xs-best | 3.74 s | 0.683 | 26,753 | 0.96× |

**So far in this cell:** coalesce1m 0.99× over 2 blocks; recv1 0.95× over 2 blocks; recv2 1.02× over 2 blocks; xs-best 0.97× over 2 blocks.

## H6-pair-best-default

*mars · run 20261017T121639Z · block 7 (attempt 0) · mixed-threshold, fresh, neo→mars · 2026-10-17 14:56 UTC*

**Latest block:** In block 7, rsync was fastest at 13.11 seconds against the xs control's 13.43, a speed of 1.02x, while xs-best was slightly slower at 0.99x. Across 8 blocks in this cell, rsync averages 1.02x and xs-best 1.00x, so the arms are essentially tied. No question was set for this experiment, so this bears on nothing beyond the cell's picture.

*Summary by Claude Sonnet 5.5, written from the numbers below.*

| Arm | Time (durable_s) | Gb/s | Files/s | Speed vs control |
|---|---|---|---|---|
| xs (control) | 13.4 s | 0.895 | 112 | 1× |
| xs-best | 13.6 s | 0.886 | 111 | 0.99× |
| rsync | 13.1 s | 0.917 | 114 | 1.02× |

**So far in this cell:** rsync 1.02× over 8 blocks; xs-best 1.00× over 8 blocks.

## G2-10g-zfs

*mac · run 20261017T133650Z · block 7 (attempt 0) · large-text, fresh, mac→freya-zfs · 2026-10-17 14:18 UTC*

**Latest block:** In block 7, write1m was fastest at 9.88 s versus the xs control's 10.35 s, a speed of 1.05x (5% faster). xs-best came in at 0.92x and rsync at 0.50x, taking about twice as long as the control. Across 8 blocks, write1m averages 1.02x, xs-best 0.99x and rsync 0.51x, so this block fits the pattern. No question is set for this experiment, so there is nothing further to tie it to.

*Summary by Claude Sonnet 5.5, written from the numbers below.*

| Arm | Time (durable_s) | Gb/s | Files/s | Speed vs control |
|---|---|---|---|---|
| xs (control) | 10.3 s | 6.643 | 1 | 1× |
| xs-best | 11.2 s | 6.141 | 1 | 0.92× |
| rsync | 20.7 s | 3.322 | 0 | 0.50× |
| write1m | 9.88 s | 6.958 | 1 | 1.05× |

**So far in this cell:** rsync 0.51× over 8 blocks; write1m 1.02× over 8 blocks; xs-best 0.99× over 8 blocks.

## G1-10g-large-tune

*mac · run 20261017T124214Z · block 7 (attempt 0) · mixed-bimodal, fresh, freya→mac · 2026-10-17 13:34 UTC*

**Latest block:** In block 7 the control xs was fastest at 3.92 s (2.85 Gbps), and every tuned arm was slower: block4m reached 0.98x, streams8 0.97x, jobs16 and all-four 0.93x, and queues 0.89x. Across 8 blocks in this cell, no arm has beaten the control, with cumulative speeds between 0.95x and 0.98x. No question was set for this experiment, so this only suggests the tuning does not help here.

*Summary by Claude Sonnet 5.5, written from the numbers below.*

| Arm | Time (durable_s) | Gb/s | Files/s | Speed vs control |
|---|---|---|---|---|
| xs (control) | 3.92 s | 2.845 | 5,097 | 1× |
| streams8 | 4.05 s | 2.753 | 4,933 | 0.97× |
| block4m | 4.01 s | 2.782 | 4,985 | 0.98× |
| queues | 4.43 s | 2.52 | 4,515 | 0.89× |
| jobs16 | 4.21 s | 2.648 | 4,746 | 0.93× |
| all-four | 4.21 s | 2.649 | 4,746 | 0.93× |

**So far in this cell:** all-four 0.95× over 8 blocks; block4m 0.98× over 8 blocks; jobs16 0.96× over 8 blocks; queues 0.97× over 8 blocks; streams8 0.95× over 8 blocks.

## H1b-pair-ceiling-mars

*mars · run 20261017T121636Z · block 7 (attempt 0) · small-flat, fresh, neo→mars · 2026-10-17 13:19 UTC*

**Latest block:** In block 7, local-x4 was fastest at 0.64 s against the control's 2.98 s, a speed of 4.63x, while local-x1 reached 1.70x at 1.75 s. Across 8 blocks in this cell, local-x4 averages 4.55x and local-x1 1.70x, so this block matches the running picture. No question was set for this experiment, so I draw no conclusion beyond the cell itself.

*Summary by Claude Sonnet 5.5, written from the numbers below.*

| Arm | Time (durable_s) | Gb/s | Files/s | Speed vs control |
|---|---|---|---|---|
| xs-z-best (control) | 2.98 s | 0.858 | 33,593 | 1× |
| local-x1 | 1.75 s | 1.458 | 57,072 | 1.70× |
| local-x4 | 642 ms | 3.975 | 155,644 | 4.63× |

**So far in this cell:** local-x1 1.70× over 8 blocks; local-x4 4.55× over 8 blocks.

## H1a-pair-ceiling-neo

*mars · run 20261017T121633Z · block 7 (attempt 0) · small-deep, fresh, mars→neo · 2026-10-17 12:57 UTC*

**Latest block:** In block 7, no arm beat the control: xs-z-best took 13.5 s, local-x4 was essentially tied at 1.00x (13.55 s), and local-x1 was slower at 0.95x (14.2 s). Across 8 blocks in this cell, local-x4 averages 1.02x and local-x1 0.96x, so local-x4 looks level with the control and local-x1 slightly behind. No question was set for this experiment, so this result is not tied to a specific hypothesis.

*Summary by Claude Sonnet 5.5, written from the numbers below.*

| Arm | Time (durable_s) | Gb/s | Files/s | Speed vs control |
|---|---|---|---|---|
| xs-z-best (control) | 13.5 s | 0.189 | 7,405 | 1× |
| local-x1 | 14.2 s | 0.18 | 7,059 | 0.95× |
| local-x4 | 13.6 s | 0.188 | 7,379 | 1.00× |

**So far in this cell:** local-x1 0.96× over 8 blocks; local-x4 1.02× over 8 blocks.

## G0-10g-baseline

*mac · run 20261017T121630Z · block 1 (attempt 0) · real-congress, fresh, mac→freya · 2026-10-17 12:41 UTC*

**Latest block:** In this block, xs-best was fastest at 1.06x the xs control (5.98 s against 6.34 s), while rsync was far slower at 0.25x (25.5 s). The running picture for this cell is consistent: xs-best is at 1.06x and rsync at 0.26x, but each rests on only two blocks, so the evidence is still thin. No question was set for this experiment, so nothing here bears on it.

*Summary by Claude Sonnet 5.5, written from the numbers below.*

| Arm | Time (durable_s) | Gb/s | Files/s | Speed vs control |
|---|---|---|---|---|
| xs (control) | 6.33 s | 1.464 | 34,180 | 1× |
| xs-best | 5.98 s | 1.55 | 36,193 | 1.06× |
| rsync | 25.5 s | 0.364 | 8,494 | 0.25× |

**So far in this cell:** rsync 0.26× over 2 blocks; xs-best 1.06× over 2 blocks.

## H0-pair-baseline

*mars · run 20261017T021151Z · block 6 (attempt 0) · real-congress, fresh, mars→neo · 2026-10-17 04:09 UTC*

**Latest block:** In block 6, xs-z-best was fastest at 10.3 s versus the xs-z control's 14.7 s, a speed of 1.42x, while rsync-z was slower at 0.88x (16.6 s). Across seven blocks in this cell, xs-z-best averages 1.18x and rsync-z 0.76x, so this block shows a bigger xs-z-best gain than usual but the direction matches. No question is set for this experiment, so this is baseline context only.

*Summary by Claude Sonnet 5.5, written from the numbers below.*

| Arm | Time (durable_s) | Gb/s | Files/s | Speed vs control |
|---|---|---|---|---|
| xs-z (control) | 14.7 s | 0.631 | 14,743 | 1× |
| xs-z-best | 10.3 s | 0.898 | 20,967 | 1.42× |
| rsync-z | 16.6 s | 0.558 | 13,029 | 0.88× |

**So far in this cell:** rsync-z 0.76× over 7 blocks; xs-z-best 1.18× over 7 blocks.

## D1-mac-sender-knobs

*mac · run 20261017T005544Z · block 2 (attempt 0) · small-deep, fresh, mac→mars · 2026-10-17 01:38 UTC*

**Latest block:** In block 2, all-three was fastest at 1.07x the xs-best control (9.7 s versus 10.35 s), while soft256 was slowest at 0.77x. The other arms also trailed the control: scan-all 0.98x, batch256 0.88x, coalesce1m 0.85x. Across three blocks, all-three is at 1.05x, scan-all 0.98x, coalesce1m 0.94x, batch256 0.87x and soft256 0.72x. That is still only three blocks, so the picture is thin. No question was set for this experiment, so I draw no conclusion beyond the cell.

*Summary by Claude Sonnet 5.5, written from the numbers below.*

| Arm | Time (durable_s) | Gb/s | Files/s | Speed vs control |
|---|---|---|---|---|
| xs-best (control) | 10.3 s | 0.247 | 9,662 | 1× |
| batch256 | 11.7 s | 0.217 | 8,511 | 0.88× |
| scan-all | 10.6 s | 0.241 | 9,429 | 0.98× |
| coalesce1m | 12.2 s | 0.21 | 8,222 | 0.85× |
| soft256 | 13.4 s | 0.191 | 7,483 | 0.77× |
| all-three | 9.71 s | 0.263 | 10,303 | 1.07× |

**So far in this cell:** all-three 1.05× over 3 blocks; batch256 0.87× over 3 blocks; coalesce1m 0.94× over 3 blocks; scan-all 0.98× over 3 blocks; soft256 0.72× over 3 blocks.

## L2-noatomic-confirm

*neo · run 20261016T152054Z · block 1 (attempt 0) · small-opaque, fresh, neo→freya · 2026-10-17 01:10 UTC*

**Question:** Does skipping the write-then-rename step (--no-atomic) make fresh copies of flat small-file trees at least 3% faster?

**Latest block:** This block did not produce a usable comparison. The control arm (xs) was voided by a harness error, a sync call that failed on a missing path, so no speed ratio could be computed. The no-atomic arm alone finished in 3.032 s (0.842 Gbps, about 32,982 files/s). The cell's running figure for no-atomic is 1.16x, but it rests on a single block, so the evidence is thin and does not yet settle the 3% question.

*Summary by Claude Sonnet 5.5, written from the numbers below.*

| Arm | Time (wall_s) | Gb/s | Files/s | Speed vs control |
|---|---|---|---|---|
| xs (control) | void: harness error: freya: `sync -f /mnt/nvme/xsbench/work/20261016T152054Z-L2-noatomic-confirm/small-opaque.fresh.neo-freya.sender.warm` exited 1: sync: error opening '/mnt/nvme/xsbench/work/20261016T152054Z-L2-noatomic-confirm/small-opaque.fresh.neo-freya.sender.warm': No such file or directory | — | — | 1× |
| no-atomic | 3.03 s | 0.842 | 32,982 | — |

**So far in this cell:** no-atomic 1.16× over 1 block.

## K3-congress-cold

*neo · run 20261016T222943Z · block 5 (attempt 0) · real-congress, fresh, neo→freya, cold cache · 2026-10-17 01:04 UTC*

**Question:** When nothing is cached, as on a first backup, how do xs and rsync compare on 216,000 small files?

**Latest block:** In block 5, the fastest arm was xs-z-best at 1.01x the xs-z control (10.26 s vs 10.37 s), essentially a tie. Plain xs ran at 0.90x and rsync at 0.30x, taking 34.3 s. Across six blocks in this cell, rsync averages 0.32x, xs 0.91x and xs-z-best 1.05x, so on cold 216,000-file copies xs is consistently roughly three times faster than rsync.

*Summary by Claude Sonnet 5.5, written from the numbers below.*

| Arm | Time (durable_s) | Gb/s | Files/s | Speed vs control |
|---|---|---|---|---|
| xs-z (control) | 10.4 s | 0.894 | 20,875 | 1× |
| xs-z-best | 10.3 s | 0.904 | 21,103 | 1.01× |
| xs | 11.6 s | 0.802 | 18,723 | 0.90× |
| rsync | 34.3 s | 0.27 | 6,310 | 0.30× |

**So far in this cell:** rsync 0.32× over 6 blocks; xs 0.91× over 6 blocks; xs-z-best 1.05× over 6 blocks.

## P3b-hdd-writeback

*mac · run 20261016T223339Z · block 5 (attempt 0) · small-flat, fresh, mac→mars-hdd · 2026-10-17 00:53 UTC*

**Question:** On a hard drive, does flushing while the copy runs (eager writeback) get small and mixed trees safely there sooner?

**Latest block:** In block 5, xs-best-eager was fastest at 5.99 s to durable versus 9.13 s for the xs-best control, a speed of 1.52x, while xs reached 1.14x. Across 6 blocks in this cell, xs-best-eager averages 1.18x and xs 1.35x, so xs leads overall despite trailing here. For the question, eager writeback helped in this block, but the running ratio is modest and below xs, so it does not yet show a reliable advantage on the hard drive.

*Summary by Claude Sonnet 5.5, written from the numbers below.*

| Arm | Time (durable_s) | Gb/s | Files/s | Speed vs control |
|---|---|---|---|---|
| xs-best (control) | 9.13 s | 0.28 | 10,953 | 1× |
| xs-best-eager | 5.99 s | 0.427 | 16,703 | 1.52× |
| xs | 8.02 s | 0.319 | 12,474 | 1.14× |

**So far in this cell:** xs 1.35× over 6 blocks; xs-best-eager 1.18× over 6 blocks.

## K2b-tmpfs-neo

*neo · run 20261016T222957Z · block 5 (attempt 0) · small-flat, fresh, freya→neo-shm · 2026-10-17 00:40 UTC*

**Question:** Does xs copy small files into the Pi's RAM any faster than onto its NVMe drive?

**Latest block:** In block 5, xs-z-best was fastest at 1.21x the control xs-z (1.99 s against 2.41 s), while xs and xs-best were slower at 0.80x and 0.79x. Across six blocks in this cell, xs-z-best averages 1.17x, xs 0.80x and xs-best 0.78x, so this block matches the pattern. This cell compares tool settings only for the copy into RAM; it has no NVMe comparison, so it does not yet answer the RAM-versus-NVMe question.

*Summary by Claude Sonnet 5.5, written from the numbers below.*

| Arm | Time (durable_s) | Gb/s | Files/s | Speed vs control |
|---|---|---|---|---|
| xs-z (control) | 2.41 s | 1.061 | 41,554 | 1× |
| xs-z-best | 1.99 s | 1.283 | 50,246 | 1.21× |
| xs | 3.00 s | 0.851 | 33,342 | 0.80× |
| xs-best | 3.05 s | 0.837 | 32,767 | 0.79× |

**So far in this cell:** xs 0.80× over 6 blocks; xs-best 0.78× over 6 blocks; xs-z-best 1.17× over 6 blocks.

## K2a-tmpfs-freya

*neo · run 20261016T223005Z · block 5 (attempt 0) · real-congress, fresh, neo→freya-shm · 2026-10-17 00:24 UTC*

**Question:** Does xs copy small files into freya's RAM any faster than onto its NVMe drive?

**Latest block:** In block 5, xs-z-best was fastest at 1.07x the control xs-z (7.6 s vs 8.1 s), while xs and xs-best were slower at 0.72x and 0.74x. Across six blocks in this cell, xs-z-best averages 1.00x, so its edge here looks like noise, and xs and xs-best sit near 0.70x and 0.73x. This cell only covers copies into freya's RAM, so it can't say whether RAM beats NVMe without the matching NVMe cell.

*Summary by Claude Sonnet 5.5, written from the numbers below.*

| Arm | Time (durable_s) | Gb/s | Files/s | Speed vs control |
|---|---|---|---|---|
| xs-z (control) | 8.14 s | 1.139 | 26,591 | 1× |
| xs-z-best | 7.63 s | 1.215 | 28,361 | 1.07× |
| xs | 11.4 s | 0.816 | 19,059 | 0.72× |
| xs-best | 11.0 s | 0.846 | 19,759 | 0.74× |

**So far in this cell:** xs 0.70× over 6 blocks; xs-best 0.73× over 6 blocks; xs-z-best 1.00× over 6 blocks.

## K1-congress-ceiling

*neo · run 20261016T223011Z · block 5 (attempt 0) · real-congress, fresh, neo→freya · 2026-10-16 23:54 UTC*

**Question:** Is the receiver's disk what limits copying small files, or is it something before it?

**Latest block:** In block 5, local-x8 was fastest at 2.79 seconds against the control's 8.24, a speed of 2.95x, with local-x4 close behind at 2.87x and local-x1 at 1.63x. Across six blocks in this cell, local-x8 averages 3.38x, local-x4 3.34x and local-x1 1.87x, so this block ran somewhat below the running picture. The gain from one to four streams is large while four to eight is negligible, which suggests something other than the receiver's disk limits small-file copying, though this alone doesn't settle the question.

*Summary by Claude Sonnet 5.5, written from the numbers below.*

| Arm | Time (durable_s) | Gb/s | Files/s | Speed vs control |
|---|---|---|---|---|
| xs-z (control) | 8.23 s | 1.126 | 26,291 | 1× |
| xs-z-best | 8.34 s | 1.112 | 25,961 | 0.99× |
| local-x1 | 5.04 s | 1.84 | 42,951 | 1.63× |
| local-x4 | 2.87 s | 3.231 | 75,438 | 2.87× |
| local-x8 | 2.79 s | 3.323 | 77,592 | 2.95× |

**So far in this cell:** local-x1 1.87× over 6 blocks; local-x4 3.34× over 6 blocks; local-x8 3.38× over 6 blocks; xs-z-best 1.12× over 6 blocks.

## P2b-receiver-ceiling

*mac · run 20261016T220110Z · block 5 (attempt 0) · small-deep, fresh, mac→mars · 2026-10-16 23:33 UTC*

**Question:** How fast can mars create small files by itself, and how close does xs come to that?

**Latest block:** In block 5, local-x8 was fastest at 2.59 s, 8.11x the xs-best control (20.995 s), with local-x4 close behind at 7.78x and xs-best-eager at 1.74x. Across six blocks, the cumulative speeds are 4.66x for local-x4, 3.69x for local-x8, 3.35x for local-x1 and 1.15x for xs-best-eager, so this block ran higher than the running picture. For the question, mars creating files locally runs several times faster than xs-best, so xs is well short of that ceiling.

*Summary by Claude Sonnet 5.5, written from the numbers below.*

| Arm | Time (durable_s) | Gb/s | Files/s | Speed vs control |
|---|---|---|---|---|
| xs-best (control) | 21.0 s | 0.122 | 4,763 | 1× |
| xs-best-eager | 12.1 s | 0.212 | 8,288 | 1.74× |
| local-x1 | 4.43 s | 0.576 | 22,572 | 4.74× |
| local-x4 | 2.70 s | 0.947 | 37,074 | 7.78× |
| local-x8 | 2.59 s | 0.986 | 38,611 | 8.11× |

**So far in this cell:** local-x1 3.35× over 6 blocks; local-x4 4.66× over 6 blocks; local-x8 3.69× over 6 blocks; xs-best-eager 1.15× over 6 blocks.
