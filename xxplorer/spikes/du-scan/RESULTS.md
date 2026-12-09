# Spike D0.1: disk-usage scan speed and memory — results

plan-ncdu.md §13 D0. Run 2026-12-01 on the owner's machine: 24 threads, CachyOS (Linux 7.3),
release build, read-only metadata walks, each run capped (`--max-secs`). Raw tables are in
`runs/`.

**Verdict: the plan holds, with four changes for D1** (below). A parallel walk matches ncdu's
threaded scanner, memory is under budget without small-file aggregation, and the treemap can
show a scan while it runs. Cold scans of the HDD pool are slow enough that the scan cache
(plan-ncdu §3.5) is essential.

## The machine's filesystems

| Mount | What it is | Items |
|---|---|---|
| `/mnt/nvme` | ext4 on NVMe (Solidigm) | 11.67 M (2.04 M dirs), 240 GiB |
| `/`, `/home` | ZFS (`zpcachyos`) on NVMe | `/home` > 11.5 M, 1.4 TB |
| `/mnt/raid6/*` | ZFS pool `tank` on 16 × 6 TB HGST HDDs; **every media folder is its own dataset** | mostly large files: `comics` 233 k items / 7 TiB, `roms` 27 k items / 3.8 TiB |

## Results

**ext4 on NVMe, warm** (`runs/mnt-nvme-ext4.md`), all 11.67 M items:

| Method | 1 thread | 4 | 8 | 16 | 32 |
|---|---|---|---|---|---|
| `std` (`read_dir` + `metadata`) | 64 k/s (capped) | 182 k/s (capped) | 320 k/s, 36.5 s | 518 k/s, **22.6 s** | 668 k/s, **17.5 s** |
| `raw` (`getdents64` + `statx` `DONT_SYNC`) | 84 k/s (capped) | 186 k/s (capped) | 318 k/s, 36.7 s | 526 k/s, **22.2 s** | 590 k/s, 19.8 s |

Reference on the same tree, same session: **ncdu 2.9.2 `-t16`: 23.4 s** (`-t1`: 207.9 s), and
`du -sx`: 221 s. So the spike's walk is at parity with ncdu's threaded scanner and faster than
it single-threaded (84 k/s vs 56 k/s).

**ZFS on NVMe, warm** (`runs/home-zfs-nvme.md`), `/home`, each run capped at 45 s:

| Threads | 1 | 4 | 8 | 16 | 24 | 32 |
|---|---|---|---|---|---|---|
| items/s (`raw`) | 62 k | 207 k | 237 k | 247 k | 256 k | 245 k |

ZFS flattens at **~250 k items/s from 8 threads**; more threads neither help nor hurt. `std`
×16 was the same (256 k/s).

**ZFS on HDDs, cold** (`runs/raid6-comics-cold.md`): each thread count scanned a different,
similar subtree seen for the first time (so the ARC couldn't help):

| Threads | 1 | 4 | 16 | 32 | 64 |
|---|---|---|---|---|---|
| items/s | 4.6 k | 13.9 k | 16.8 k | 22.7 k | 26.1 k |

Those subtrees are small (2–10 k items), so the numbers are indicative. A sustained cold scan of
the whole `comics` dataset at 32 threads: **233,533 items in 33.5 s = 7.0 k items/s**. Spinning
disks keep gaining from more threads (a deeper I/O queue across 16 drives), unlike NVMe. Warm
(second) scans of the same trees run at 0.8–1.3 M items/s from the ARC.

**Memory** (the real 48-byte node of plan-ncdu §4, names in one byte arena): **62–67 bytes per
node used** on the NVMe trees (14–19 bytes of name on average); 75–92 B/node on the media
datasets, whose names are long. RSS grew ~740 MiB for 11.67 M nodes (~66 B/node). Budget
(≤ 80 B/node; 1 M nodes ≤ 80 MB) is met without collapsing small files.

**Bottom-up aggregation** of 11.67 M nodes after the walk: 27–430 ms (dominated by page faults
on first touch).

## Changes for D1 (and plan-ncdu.md)

1. **"One filesystem" must mean one *pool* on ZFS (and one filesystem on btrfs).** Every ZFS
   dataset has its own `st_dev`, so scanning `/mnt/raid6` with a plain device check stopped at
   14 dataset mount points (`runs/raid6-pool-root.md`). D1 decides "same filesystem" from
   `/proc/self/mountinfo`: same `zfs` pool (the source before the first `/`) or the same btrfs
   filesystem UUID counts as one, with the setting's description saying so.
2. **Cancel inside a directory, not only between directories.** A 30 s cap overran to 58.7 s
   on the HDD pool, because one cold directory took ~29 s to `statx`. D1 checks the cancel
   token in the per-entry loop, and progress reports the directory being read.
3. **Send a directory's batch before queueing its subfolders.** The first version queued
   subfolders first; a fast child's batch then reached the aggregator before its parent's and
   indexed past the arena's end (a panic on the HDD pool). With a FIFO channel and this order,
   a parent always arrives first.
4. **`threads = auto` = min(32, 2 × CPUs)**, on every device: NVMe ext4 still gains up to 32,
   ZFS on NVMe is flat from 8 (so 32 costs nothing), and spinning arrays want 32–64. A
   per-device policy isn't worth its complexity.

Also decided:

- **Use the `raw` reader** (`openat` + `getdents64` + `statx`). At high thread counts it's no
  faster than `std`, but it's 30% faster on one thread, takes `AT_STATX_DONT_SYNC` (saves a
  round trip per file on network mounts), and opens subfolders relative to their parent's fd in
  D1, which closes the rename race a path-based walk has.
- **No small-file aggregation** for v1 (memory is within budget). Use a **chunked arena** (fixed
  64 Ki-node chunks) instead of one growing `Vec`, so the arena never doubles its peak while
  growing (the spike reports used bytes; a `Vec` can briefly hold 2×).
- **Hard links count once in both sizes**, as `du` and ncdu do (the spike's first version
  de-duplicated only allocated size and over-counted apparent size by 9% on a Cargo tree).
- **Totals check:** on `third_party/mkit` (17,406 items) the spike's item count matches `find`,
  allocated size matches `du`, and apparent size matches `du --apparent-size`.

## Not measured

- **Cold scans on NVMe.** Dropping caches needs root (`echo 3 > /proc/sys/vm/drop_caches`, and
  ZFS's ARC only partly follows it); not done without the owner. The HDD figures above are cold
  because each tree was new to the ARC.
- **Very large single directories** (100 k+ entries): none on this machine; D1's fault tests
  build one.

## Reproduce

```bash
cargo build --release -p xx-spikes --bin spike-du-scan
target/release/spike-du-scan /mnt/nvme --methods std,raw --threads 1,4,8,16,32 --max-secs 45
```
