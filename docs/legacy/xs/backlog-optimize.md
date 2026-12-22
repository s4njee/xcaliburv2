# xs-rs optimization backlog

Areas to explore for speed, CPU, memory, and the other costs a transfer has: bytes on the wire,
writes to the destination, latency, energy. Written 2026-12-08.

This is a list of open questions and candidate changes, not a plan of record. It collects in one
place what other documents found or left open:

- [research-performance.md](../../../xs/research-performance.md) has the memory analysis (Part I, S1–A2) and
  the Pi Zero 2 W target (Part II, epics PI-0 to PI-9). Items here link to it rather than repeat it.
- [rs/backlog-speed.md](rs-backlog-speed.md) is the finished work that brought xs-rs level with
  the C++ engine.
- [experiments.md](../../../xs/experiments.md) is the lab's method: corpora, blocks, verdicts. A claim from
  this backlog becomes a result there.

Rust only: every item is about `rs/xs-rs`.

## How to read an item

Each item gives:

- **what** to try;
- **why**: the evidence so far, with its source;
- **measure**: the run that decides it;
- **size**: S (a day or less), M (a few days), L (a week or more);
- **status**: open, measuring, or done (with the commit).

Each result reports the same numbers as the lab:

- wall and settled time (after `sync`);
- CPU seconds on each end, sshd included;
- peak RSS on each end;
- bytes on the wire;
- write IOs at the destination;
- syscalls per file, where per-file cost is the question.

A change is adopted only if it moves its target outside run-to-run noise without regressing the
others (experiments.md §5.8). Known noise: csearchv3 no-ops to the Mac vary from 20 to 30 s,
whatever the build.

## Where things stand

| | Today | Reference |
|---|---|---|
| Fresh copy over a pipe, 77k files, `-az` | 1.03 s | rsync 7.08 s |
| Local fresh copy, same tree | 1.16 s | C++ xs 0.39 s (clones and `copy_file_range`) |
| csearchv3 (1.82M entries) to the Mac, receiver peak | 290–333 MiB after S1, R1 and R2 | 1.4–1.5 GB before; rsync 26–64 MB |
| Pi stand-in, 400k-file copy, receiver peak | 39–43 MiB after S3 | 113–158 MiB before S3 |
| Pi stand-in, 1M-file copy, receiver peak | 49, 76 MiB | target 64 MiB |
| csearchv3 sender peak, local copy | 145–181 MiB after M5 | 241–249 before |
| Pi stand-in, small corpus over the shaped link | 89% of the card ceiling | tar 100% |
| Large files over the shaped link | 95% of the link | every tool 95–96% |

The memory work bounded the tree-sized part. What is left is per-directory state kept to the end,
fixed buffers sized for a LAN, and per-file costs on slow storage.

---

## 1. Memory

### M1. Bound the sender's walk (S3)

**Done (412e6d6c).**

- **What it does.** The walk lists no further while 32k listed entries wait for their NEED and their reads.
- **Results.** On the Pi stand-in, a 400k-file copy's receiver went from 113–158 MiB to 39–42 MiB. A local 400k-file copy on freya went from 71–119 MiB per side to 20–39. Speed did not change.
- **Mac.** The receiver went from 396–407 MiB to 312–327 on csearchv3. What is left is R3's `FinalDir`s.
- **Sender.** Peaks on csearchv3 copies did not fall. They are set by allocator retention (M5), not listings (research-performance.md §16).
- **Open.** The window's size against round-trip time (L2).

### M1b. What `--direct` holds and copies

- **Status.** Done 2026-12-13, with the CPU side of it.
- **What.** Records are sealed and opened in place, large files are read straight into the block that is sent, buffers
  go back for reuse, the connections share one 24 MiB budget for waiting data, and there are three of them instead of
  eight. The writer wakes one waiting worker at a time.
- **Result.** freya to apollo over 10 GbE, both encoding: CPU at both ends down by a quarter on large and mixed files at
  the same speed, and the sender's peak on mixed files from 364 to 54 MiB. Faster than one rsync and four at once on
  small, mixed and large files, for less CPU.
- **Figures and what did not help:** [../tools/xsh/tuning-notes.md](../../../tools/xsh/tuning-notes.md).
- **Left.** Over plain ssh, large files only tie with rsync, for 15–20% more CPU. Writing to a disk was not measured.

### M2. Apply directory finals as subtrees finish (R3)

- **What.** A directory's mode and times are applied once everything inside it is done, and its `FinalDir` is dropped then (research-performance.md §6).
- **Why.** Every directory keeps a `FinalDir` (a `PathBuf` and an `Attrs` of 168 B) until the end of the run. On csearchv3, with 472k directories, that is most of the 190–250 MiB left on a no-op.
- **Interim step, if R3 waits.** Store the destination-relative bytes and a 32-byte attribute record instead (~150 → ~60 MB).
- **Measure.** csearchv3 no-op on the Mac. The PI-2 condition: peak flat between 100k and 1M entries.
- **Size.** M.

### M3. Compact sender records after encoding (S2)

- **What.** Once a DIR frame is built, `SentDir` keeps only what NEED and the reads use: name, size, kind, and an optional box for sums, xattrs and hard-link data (research-performance.md §6).
- **Why.** S3 bounds how many entries are alive, and S2 shrinks each one from about 470 B to about 50. With both, the window could grow (helping high-RTT no-ops, L3) at no memory cost.
- **Size.** M.

### M4. Slim `Attrs` (A1)

- **What.** Box the xattr and ACL sets, and the hard-link and ctime fields, behind `Option`. `Attrs` drops from 168 B to about 40.
- **Why.** `Attrs` is in every entry on both ends, in every `FinalDir`, and in every walk task.
- **Size.** S–M, mechanical.

### M5. Allocator behaviour (A2): two arenas and reused DATA buffers

**Done (ee501220).**

- **What it does.** On Linux with glibc, xs-rs limits malloc to two arenas unless `MALLOC_ARENA_MAX` is set. Large buffers are reused through a small pool, compressed frames go out at their own size, and each thread keeps one zstd context.
- **Results.** A local csearchv3 copy's sender went from 241–249 MiB to 145–181 at the same speed (research-performance.md §17). The arena limit did it; the pool alone did not move the peak.
- **Rejected.** mimalloc (higher and slower), a pinned mmap threshold (15–25% slower), `malloc_trim` every second (no effect).
- **Open.** The stand-in's 1M-file receiver (49 and 76 MiB with S3), which should narrow with the same arena limit. Not yet run: neo was unreachable.

### M6. Size buffers by link rate, from one budget

- **Done first (a8aea179).** The outbox's bound was 96 MiB in practice: frames stopped counting when the writer took them, not when they were written. Now they count until written.
- **What.**
  - The outbox's `MAX_QUEUED` is a fixed 48 MiB. Make it about 2 s of the measured rate, between 1 and 48 MiB.
  - The receiver's `QUEUE_MAX` (16 MiB), the 256 KiB DATA batches and the per-worker buffers should come from one memory budget.
- **Why.**
  - The stand-in's tree peaked at 71–102 MiB on large files with the link unshaped. Its queues were filling.
  - On a 4 MB/s link, 48 MiB is 12 s of queue. That delays the compression controller's view of the link, progress and Ctrl-C (PI-2, PI-7).
- **Size.** M.

### M7. Cap the zstd window the receiver must hold

- **What.** The receiver advertises a memory budget at the handshake, and the sender clamps `windowLog` so that decompression state × workers fits.
- **Why.** It is needed before the level ladder goes above 6 (W1), because higher levels use larger windows.
- **Size.** S–M. It changes the protocol and is negotiated.

### M8. Small thread stacks

- **What.** Spawn workers with an explicit stack size of 256 KiB or less, after checking the deepest recursion.
- **Why.** The default is 2 MiB of reserve per thread. Little of it is touched, but on 512 MB it counts toward commit limits and makes RSS noisy.
- **Size.** S.

### M9. The walk's pending-directory queue

- **What.** Bound `WorkState::walks`, the queued `WalkTask`s, or make a task lighter: its path is the parent's plus a name, so `rel` and `path` need not both be owned.
- **Why.** S3 bounds listed entries, not directories queued to walk. A directory with 100k subdirectories queues 100k walk tasks, each with two owned paths and an `Attrs`, before any of them is listed. That is about 30 MB on W7-like trees.
- **Measure.** A synthetic tree with one directory of 100k empty subdirectories, sender peak.
- **Size.** S–M.

### M10. One huge listing

- **What.** Split a listing larger than the window into several DIR frames for the same directory. This changes the protocol (a continuation flag).
- **Why.**
  - S3 lets a directory larger than the window go through alone, so W7's flat directory of 102,089 entries costs its full size on both ends.
  - The receiver also compares it as one unit on one worker.
- **Measure.** First measure a flat 100k directory on the stand-in. It may fit already.
- **Size.** L.

### M11. Hard-link tables

- **What.** Measure what `-H` keeps per linked inode on both ends, and whether entries can be dropped once every name is seen (`nlink` known).
- **Why.** The build trees in W6 have many hard links. They have not been measured.
- **Size.** S to measure.

---

## 2. CPU

### C1. Profile both ends, per file and per byte

- **What.** Run `perf record -g` on the sender and receiver (and sshd) for three cases:
  - small files, fresh;
  - small files, no-op;
  - large files, fresh.

  Do this on freya, the Mac and the stand-in. Produce cycles per file and cycles per byte by stage (research-performance.md §10).
- **Why.**
  - Nothing has a current breakdown.
  - The stand-in spends about 2.4 A76-seconds per 10k files, the same as rsync and twice tar.
- **Size.** S per host. This should come before C2 to C8.

### C2. Syscalls per file

- **What.** Run `strace -f -c` on a 100k small-file copy and no-op. Count against rsync (about 21 per file) and C++ xs (about 31).
- **Why.** backlog-speed §5 removed many calls, but nobody has recounted since.
- **Candidates.**
  - `statx` asking only for the fields the comparison needs (std's `DirEntry::metadata` asks for all of them).
  - Larger `getdents64` buffers.
  - No `fstat` after `openat`.
- **Size.** S to count, M to cut.

### C3. The XXH3-64 frame check

- **What.** Measure its share of receiver CPU. If it is material, check only frames whose payload is not already covered by zstd's own checksum, or fold the check into decompression.
- **Why.** It is a second pass over every byte. On the A53 that is visible.
- **Size.** S to measure.

### C4. Copies and wakeups on the receive path

- **What.**
  - Read the pipe in large chunks after raising its size with `F_SETPIPE_SZ`.
  - Decompress straight into the write buffer.
  - Write a small-file batch with fewer calls.
- **Why.** Each step is one more copy and wakeup per frame. On four slow cores these compete with sshd (PI-4).
- **Measure.** Context switches per MB and CPU per GB, on large files into `/dev/shm` on the stand-in.
- **Size.** M.

### C5. Worker counts from the machine

- **What.** Choose sender and receiver jobs from core count and measured latency, not constants. Sweep -j1 to -j4 on the stand-in, and -j2 to -j16 on freya and the Mac.
- **Why.**
  - `DEFAULT_SENDER_JOBS` is 8, which is twice the Pi's cores (PI-9).
  - `DEFAULT_JOBS` (4 receivers) was tuned on the Mac.
  - The C++ lab found 4 receiving workers beat 16, and that on a 4-core sender, workers fought ssh for CPU.
- **Size.** M.

### C6. Compression attempts that fail

- **What.**
  - Measure the sample probe's cost on 100k small incompressible files (W7).
  - Extend the skip-compress list with the containers the survey found: cbz, cbr, cb7, epub, avif, heic, heif, jxl, rvz, chd, cia, nsp, xci, pbp, wbfs.
- **Why.** Every attempt that does not shrink the data is pure CPU, on the sender, which may be the Pi (PI-3).
- **Size.** S.

### C7. freya's extra system CPU with lazy directory creation

- **What.** Find out why freya's system CPU is 1–8 s higher on csearchv3 since 7db41ced, while the receiver is on the Mac.
- **Why.** It is unexplained, and the sender should not have changed. It may be more NEED round trips, or smaller frames.
- **Measure.** `perf stat` and `strace -c` on freya, both builds.
- **Size.** S.

### C8. The ssh cipher, per host pair

- **What.** Pick chacha20-poly1305 where there is no AES hardware (the A53), and AES-GCM where there is.
- **Why.** The C++ lab found AES-GCM 1.4–1.7× faster at 10 GbE. The A53 has no AES instructions.
- **Size.** S. Document it, and possibly make it the default `-e` for the install path.

---

## 3. Speed: the per-file path

### F1. The rest of the gap to tar on slow storage

- **What.** Find where xs-rs's 52k write IOs exceed tar's 46k on the small corpus (99 s against 87 s on the stand-in).
- **Candidates.**
  - Directory times set at the end, which writes each directory's inode a second time.
  - Temp names, if any remain.
  - The order of `futimens` against `close`.
- **Measure.** blktrace or `/proc/diskstats` per phase, on the stand-in's local copy.
- **Size.** M.

### F2. Stat in inode order on no-op and incremental runs

- **What.** Sort the destination `lstat`s in each directory by inode number before issuing them.
- **Why.** On ext4 the inode table is laid out by inode number, so the order sets how many card reads a cold directory costs (PI-5). On ZFS it may not matter.
- **Measure.** A cold-cache no-op of W6 on the stand-in, and of a raid6-sized tree on freya.
- **Size.** S.

### F3. Read order on spinning sources

- **What.** On the sender, read each NEED's files in inode or extent order rather than listing order.
- **Why.** The largest sources are on a raidz2 pool of spinning disks. Small-file reads there are seek-bound, and listing order is name order.
- **Measure.** A cold-cache copy of a small-file area from the pool, with the ARC dropped.
- **Size.** S–M.

### F4. Zero-length and tiny files

- **What.** A zero-length file should cost one `openat`, one `futimens` and one `close`, with no record in a DATA frame. Consider carrying tiny files' contents in the listing itself.
- **Why.** W2 has a folder of 10.9k zero-length placeholders. On any link, a tiny file costs a NEED round trip that its bytes do not justify.
- **Size.** S for empty files. M for inline contents, which changes the protocol.

### F5. Directory finals in parallel

- **What.** Apply directory modes and times on the workers instead of in one pass at the end (C++ candidate E5b). This comes for free with R3 (M2).
- **Why.** On a 472k-directory tree the final pass is serial.
- **Size.** Part of M2.

---

## 4. Speed: the per-byte path

### B1. Local copies: clones and `copy_file_range`

- **What.** On a local copy:
  - use `copy_file_range` on Linux;
  - use `FICLONE` where the filesystem shares extents (btrfs, XFS, ZFS 2.2+ block cloning);
  - use `clonefile` on APFS.
- **Why.** A local fresh copy takes 1.16 s against C++ xs's 0.39 s on the demo tree. That is the one row in the README where xs-rs is slower. The README also lists clones as a missing feature.
- **Size.** M.

### B2. Compression at 10 GbE

- **What.** Answer experiments.md RQ-Z1 and RQ-Z2:
  - Can level 3 keep up at 10 Gb/s?
  - Do zstd's negative levels match LZ4?
  - Extend the adaptive policy to negative levels at high link rates.
- **Why.** On the Mac at level 3, compressing slowed the copy below not compressing at all.
- **Size.** M.

### B3. A lone large file

- **What.** Split a lone file of 32 MiB or more into parallel ranges by default when the link is faster than one worker's read-compress-send rate. Today it happens only with an explicit `-jN`.
- **Measure.** One 8 GiB file at 10 GbE, with and without `-z`.
- **Size.** S–M.

### B4. Page-cache pollution

- **What.** For a backup, after a file is sent (sender) or written (receiver), call `posix_fadvise(DONTNEED)` on it, as an option or when the tree exceeds RAM.
- **Why.** A multi-terabyte backup evicts everything else on both hosts. On the Pi, page cache is charged to the 512 MB.
- **Measure.** Other processes' major faults during a long copy. Also the cgroup's page-cache share on the stand-in.
- **Size.** S.

---

## 5. Latency and no-op runs

### L1. No-op over a high-RTT link

- **What.** Rerun the internet-link no-op from backlog-speed.md (11 ms RTT). Back then xs-rs took 1.66× C++ xs's time on the projects tree. Then:
  - batch small DIR and NEED frames;
  - check that nothing waits a round trip per directory.
- **Why.** Every directory costs a DIR and a NEED. The parallel walk and receiver came after that measurement, so nobody knows the current ratio.
- **Measure.** E7b's `netem` delays (0, 2, 5 and 20 ms) on a small-deep no-op.
- **Size.** S to measure.

### L2. S3's window against the round trip

- **What.** Check that 32k entries is enough lead at 20 ms of RTT.
- **Why.** On a no-op, a listing is finished when its empty NEED comes back. The window then admits at most 32k entries per round trip. That is plenty on a LAN, but it could become the limit on a long link with a fast receiver.
- **Measure.** csearchv3 no-op with `netem` at 0, 5 and 20 ms, with the window at 32k and 128k.
- **Fallback.** If the window binds, size it by bytes (with S2) or scale it with the measured RTT.
- **Size.** S.

### L3. Startup and tiny transfers

- **What.** Count the round trips before the first DIR frame: ssh connect, remote exec, HELLO, F_DEST. Remove any that are not needed.
- **Why.** On a one-file transfer the fixed cost is the whole run.
- **Measure.** E3e's `tiny-one`, with ControlMaster on and off.
- **Size.** S.

### L4. Cancellation and progress latency

- **What.** Ctrl-C and progress rows should reflect the last second, not the last 12 s of queue. This follows from M6.
- **Size.** Part of M6.

---

## 6. Bytes on the wire

### W1. A higher compression ladder for slow links

- **What.**
  - Add levels 9, 12, 15 and 19 to the adaptive ladder, with their measured speeds (PI-3).
  - Let the existing capacity rule choose among them.
- **Why.**
  - On a 4 MB/s link, freya's workers can afford level 19 on text.
  - Decompression speed barely depends on the level.
- **Needs.** M7, the window cap.
- **Size.** M.

### W2. Dictionaries for small files

- **What.** Train a zstd dictionary on a sample of small files, send it once, and use it for small-file batches.
- **Why.** Small json, xml and source files compress far worse alone. The 256 KiB batches already give some context. Measure the gain over them.
- **Size.** M–L. It changes the protocol.

### W3. Compress listings on slow links

- **What.** Lower `AUTO_LISTING_MIN` (16 KiB) when the link is slow. Today automatic compression skips small listings.
- **Why.** On the small corpus every listing is one entry. On a 4 MB/s link, listing bytes can be a real share of the traffic for no-ops.
- **Measure.** Wire bytes of a no-op on the stand-in.
- **Size.** S.

### W4. A delta cost model

- **What.** Choose delta per file: it pays when the time saved on the link exceeds the time to read the basis and compute the signature on the receiver (PI-6). Today there is a fixed 1 MiB threshold.
- **Why.** On the Pi, the receiver is the weakest machine and pays for the basis read. W8 (Time Machine bands) is the test.
- **Size.** M.

---

## 7. Storage, wear and politeness

### D1. Write amplification

- **What.** Count bytes written to the device (not just IOs) per GB of source, against tar and rsync.
- **Why.** On SD cards and SSDs this is wear. The small corpus wrote 313 MB of blocks for 231 MB of tar output when directories came first.
- **Size.** S to measure. Part of F1.

### D2. A background mode

- **What.** An option, or a documented recipe, that lowers CPU and IO priority on both ends (`ioprio`, nice) and caps the rate.
- **Why.** Long backups share the machine with other work. `--bwlimit` exists, but there is no IO priority.
- **Size.** S.

### D3. Durability as an option

- **What.** Measure `--fsync`-like modes: per file, per directory, or one `syncfs` at the end.
- **Why.** No fsync is the default, as in C++. On a card, the commit interval decides what a power cut loses. Some users will want to trade speed for durability, and the cost should be known.
- **Size.** S to measure.

---

## 8. Scale and shape

| Shape | Question | Where it binds |
|---|---|---|
| 1M and 10M files | Does peak RSS stay flat (PI-2)? Does any table index by directory id and grow? | `dirs` and `generated` vectors, `FinalDir`s, the idmap |
| One flat directory of 100k+ | Listing size, worker balance, the ext4 htree on the card | M10, F2 |
| Deep chains (depth 50+) | Directory fd cache, walk-queue order, recursion | M9 |
| Many hard links | Table size, link order | M11 |
| Long paths (4 KiB) | `rel` copies per entry and per walk task | M3, M9 |
| Mixed: a few huge files among millions of small ones | Does a large file starve small-file workers, or the reverse? | B3, C5 |

Each shape becomes a synthetic corpus in `benchmarks/lab/corpora.json`, generated with no private data.

---

## 9. Energy and heat

- **E1. Sustained rate on the Pi (PI-8).** Run for 30 minutes with temperature, clock and throttle logged. CPU saved by C1–C4 should show up as a rate that does not decay.
- **E2. Idle wakeups.** Count wakeups per second while waiting on a slow link (`perf sched`, powertop). Polling loops or short timers cost battery on laptops and heat on the Pi.
- **E3. Joules per GB on the Mac.** `powermetrics` during a csearchv3 copy, against rsync. It is a cheap way to sum CPU, disk and wakeups into one number.

---

## 10. Measurement and guards

These make every item above cheaper to decide, and keep wins from regressing.

- **G1. A memory regression test.** A synthetic wide tree copied to a local receiver, then the same tree at 2× size. The peak `VmHWM` must not double (research-performance.md §7). Run it in CI.
- **G2. Benchmark smoke per pull request.** csearchv3 no-op and a 100k small-file copy on freya, recording wall, CPU, RSS and syscalls. Flag any change beyond noise.
- **G3. Harness fixes found this week.**
  - `zero_bench.py` deletes its destination afterwards, so no-ops need a separate copy first. Add a `--keep` flag or a no-op shape.
  - `peak.py` and the Mac sampler live in a scratchpad. Move them into `benchmarks/lab/`.
  - The `rusage-wrap` file can race the client's exit. Wait until the file is non-empty.
- **G4. Calibrate the stand-in.** Use a real Zero 2 W for `CORE_PCT`, the card model and the link (PI-0). Every Pi number above is an estimate until then.
- **G5. Flame graphs per release.** Keep C1's profiles for each tagged release, so a regression can be found by diffing them.
- **G6. Noise.** Find out why Mac no-ops spread from 20 to 30 s: Spotlight, thermal state, APFS caches, or the sender. Without that, no-op wins under about 3 s cannot be seen there.

---

## Suggested order

1. **M2 (R3).** Most of what is left on the Mac's receiver. M5 is done; its stand-in check waits for neo.
2. **C1 and C2.** Profiles and syscall counts make the CPU items concrete. Without them, C3–C8 are guesses.
3. **L1 and L2.** Cheap to measure, and they decide whether the S3 window or per-directory round trips limit long links.
4. **M6 and M7, then W1.** Buffers by rate and the window cap, then the compression ladder. This is the biggest lever on slow links.
5. **F1 and F2.** The rest of the card gap, and cold no-ops.
6. **B1.** Local copies, the one row where xs-rs is behind.
7. **M3 and M4.** Shrink what is left.
8. **G1 and G2** as soon as the first of these lands, so its win stays.

The rest is in order of evidence: measure first, and promote an item when a measurement shows it binds.
