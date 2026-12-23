# Architecture

This document explains how the Rust engine (`xs-rs`, `rs/xs-engine`) moves a tree, what each file
costs it, and why its receiver and memory allocator work the way they do. The [README](README.md)
covers what xs does and how to use it, and [docs/reference.md](../legacy/xs-cpp/docs/reference.md) its options. The
[backlog](backlog.md) holds the measurements behind each choice, under "Small files and no-op runs".

[The pipeline](#the-pipeline) ·
[What one file costs](#what-one-file-costs) ·
[The receiver's workers](#the-receivers-workers) ·
[Wake-ups](#wake-ups) ·
[The memory allocator](#the-memory-allocator) ·
[Where the time goes](#where-the-time-goes) ·
[How to measure](#how-to-measure)

## The pipeline

```mermaid
flowchart LR
  subgraph S["Sender"]
    direction TB
    W["Walk: DIR listings"] --> N["-j workers: read what each NEED asks for"]
    N --> P["Pack ~1 MiB DATA blocks<br/>zstd when worth it, XXH3"]
  end
  subgraph R["Receiver"]
    direction TB
    RD["Reader: frames into queues"] --> Q["Queues: listings, DATA frames, small files"]
    Q --> K["-j workers: compare, NEED, check, write"]
  end
  W ==>|DIR| RD
  K -.->|NEED| N
  P ==>|DATA| RD
```

1. **Listings.** The sender walks the source and sends each directory as a DIR frame. The
   receiver compares it with the destination directory and answers with a NEED for what is
   missing or changed. Comparison runs in parallel with the copying of earlier directories.
2. **DATA blocks.** The sender's workers read what each NEED asks for and pack many small files
   (up to 512 KiB each, `protocol::SMALL_MAX`) into one block of about 1 MiB
   (`protocol::BLOCK_TARGET`), as WHOLE records. Larger files travel as chunks. Each frame is
   checked with XXH3-64, and compressed with zstd when a sample says it is worth it.
3. **Writing.** The receiver's reader only reads: it queues each DATA frame whole, and a worker
   decompresses, checks and decodes it. A frame's small files go on a queue of their own, and
   workers write them, a directory's files at a time. Large files are assembled from chunks by a
   separate write pool (`parallel::WritePool`).
4. **Finals.** A directory's own times and modes are set once everything in it is written, and
   DONE ends the run.

## What one file costs

System calls per file, both ends, 100,000 files of 1–16 KiB copied over `tests/fakessh.sh` on
freya (2026-12-16; client + server):

| | Fresh copy | No-op |
|---|---|---|
| xs-rs | 4.3 + 4.5 = **8.9** | 1.2 + 1.2 = **2.4** |
| C++ xs (October) | 10.3 + 11.8 = 22.1 | 2.5 + 2.3 = 4.8 |
| rsync 3.5.2 | 10.5 + 18.3 = 28.8 | 1.15 + 1.13 = 2.3 |

A small file costs the sender `statx`, `openat`, `read` and `close`, and the receiver `openat`,
`pwrite64`, `utimensat` and `close`. Everything else (frame reads and writes, `mkdir`, wake-ups)
is shared across a block's files or a directory's. A no-op is one `statx` per file at each end.

Two choices keep the receiver's count low:

- **No temporary name for a new small file.** A file the destination lacks is created under its
  own name, written and closed (`file::direct_create`), so there is no `renameat`, and no second
  `fchmod`. An interrupted copy leaves a file whose times were never set, which the next run's
  quick check sends again. The options that would accept such a file as it is (`-u`,
  `--size-only`, `--ignore-existing`) keep the temporary name. rsync renames every file.
- **Owner and mode only when they change.** `fchown` and `fchmod` are skipped when the file was
  created with the right ones, as the C++ engine's `fs.cpp` does.

## The receiver's workers

The reader and the `-j` workers share one lock (`Receiving::lanes`) over three queues:

- **listings** to compare, newest first, so the walk goes deep before wide;
- **DATA frames** as they arrived, each holding its share of the lane's buffer budget;
- **small files** to write, each a `WholeJob` that points into its frame's decoded records rather
  than copying them.

Half of the workers prefer listings and half prefer files, so neither starves the other. A worker
that takes a small file also takes up to 63 more queued for the same directory, from the next 512
in the queue (`take_writes`). One worker then fills a directory while the others fill other
ones: creating files in one directory from several threads contends for that directory, and APFS
serializes them. Queued work is capped at 16 MiB (`QUEUE_MAX`); the reader waits for room before
it queues another frame.

## Wake-ups

On Linux, std's `Condvar` makes a `futex` system call on every notify, whether or not a thread is
waiting. The receiver used to notify once per small file as it queued them, and every worker
notified the "settled" condition after every job. On 100,000 small files that was 136,692
`futex` calls at the receiver, more than any other call.

Now (EXP2-B10):

- **A frame's small files are queued together.** `process_data` collects them and
  `Receiving::queue_writes` queues them under one lock, waking one worker for each directory among
  them, at most eight (`WAKE_MOST`). A worker woken for a directory takes that directory's files
  anyway, so more wakes would find nothing to do.
- **"Settled" is notified only when someone waits on it.** A thread that waits (the end pass, or the
  reader holding back while the queues are full or too many listed entries wait to be compared)
  counts itself in `settle_waiters` while it holds the queue lock, before it sleeps. A worker
  changes the queues under that lock, releases it, and notifies only if the count is above zero. A
  waiter is then either counted when the worker looks, or saw the worker's change before it slept,
  so no wake is lost.

The receiver's `futex` calls fell to 26,267 on the same run, and its system calls per file from 5.8
to 4.5. Fresh copies of the 100,000 files on freya, under load from video encodes, took 2.3–2.7 s
in place of 3.2–6.3 s. On an idle 4-core Raspberry Pi 5 the time did not change: wake-ups cost
most when the scheduler is busy.

## Large files: reads and buffers on the receive path

A pipe holds 16 pages: 64 KiB with 4 KiB pages (x86, the Pi Zero 2 W), 256 KiB with the 16 KiB
pages of the Pi 5's kernel. A 1 MiB DATA frame then takes 4 to 16 reads, and the writer blocks
and wakes as often. So each end widens the pipe it reads the protocol from to 1 MiB
(`ffi::widen_pipe`, `F_SETPIPE_SZ`): the client its child's stdout, the server its stdin, and the
receiver each `DATA_STREAMS` pipe. Anything that is not a pipe, or a pipe the kernel will not
widen, keeps its size.

The cost is in the kernel's account. Pages are allocated only as data waits, but a user's pipes
are counted at their full size against `/proc/sys/fs/pipe-user-pages-soft` (16,384 pages). Past
it, the kernel refuses to widen more pipes and gives that user's new pipes 2 pages. With 4 KiB
pages a widened pipe counts 256 pages, so about 60 at once by one unprivileged user reach the
limit: one per end of each transfer on that host, plus its data streams. root is not limited.

Compressed frames are decompressed into a buffer kept from an earlier frame (`buffers::take`), and
straight into its spare capacity (`ffi::zstd_decompress_into`), so the buffer is neither cleared
nor faulted in again. The compressed payload goes back to the pool for the next read. Before,
every frame's output was a new vector filled with zeros first: 11.6% of the receiver's user time
on compressible data.

Measured 2026-12-20 (OPT-C4), a push of 512 MiB in four files into `/dev/shm`, both ends on one host
over `fakessh`, the receiver alone, median of 6 interleaved rounds:

| neo (Pi 5, 16 KiB pages) | Before | Buffers only | Both |
|---|---|---|---|
| Random data: voluntary switches per MiB | 3.70 | 3.61 | 2.59 |
| Random data: involuntary switches per MiB | 2.98 | 3.00 | 1.12 |
| Random data: CPU ms per MiB | 3.00 | 2.99 | 3.09 |
| Text (zstd about 1.8×): user CPU | 1.27 s | 1.15 s | 1.17 s |
| Text: CPU ms per MiB | 3.82 | 3.64 | 3.61 |
| Text: voluntary switches per MiB | 4.13 | 3.94 | 3.01 |
| Text: wall | 2.89 s | 2.75 s | 2.76 s |

On freya (x86, 4 KiB pages), 256 MiB of random data, the same way: the receiver's reads fell from
16.6 to 2.5 per MiB and its voluntary context switches from 17.8 to 2.8, with CPU time unchanged
within noise.

Left: the reader's 256 KiB `BufReader` copies the start of each frame (about 6% of the receiver's
user time on text), and a batch of small files is still written with four calls a file.

## The memory allocator

The Linux releases are static musl builds, made with `zig cc` (`rs/scripts/build-release.sh`). The
`malloc` they get is slow under many small allocations and threads. In a no-op run it took 59% of
xs-rs's own CPU time on the Pi: `malloc` 25%, `free` 22%, `realloc` 12%.

So on musl targets xs-rs uses [mimalloc](https://github.com/microsoft/mimalloc) as Rust's global
allocator (`rs/xs-rs/src/main.rs`, `mimalloc` 0.1.52 without features). Other targets keep the
system allocator, which this measurement did not cover. C libraries linked in (zstd, xxHash)
still use musl's `malloc`, but they allocate little.

What it costs: mimalloc is C code compiled into a signed release, through the `libmimalloc-sys`
crate and the same `zig cc` as zstd. The release record (`release-build-record.py`) names that
crate and its checksum with the other C sources.

On the Pi, 10 rounds each (`ab-far.sh` method, below), against the same build with musl's
allocator:

| Median | musl `malloc` | mimalloc |
|---|---|---|
| No-op: wall | 0.496 s | 0.455 s |
| No-op: user CPU | 0.318 s | 0.150 s |
| No-op: user + system CPU | 0.457 s | 0.351 s |
| Fresh: wall | 4.72 s | 4.76 s |
| Fresh: user CPU | 1.58 s | 1.71 s |

A no-op's own CPU time halves. Fresh copies show no clear change: user time was 8% higher in this
run and 10% lower in an earlier one of 4 rounds, and their wall times overlap.

## Where the time goes

Profiles of both ends on the Pi 5 (`perf record -e cycles:u`, user time only), 2026-12-16:

| Run | Wall | User | System |
|---|---|---|---|
| 100,000 files of 1–16 KiB, fresh | 7.9 s | 2.1 s | 4.1 s |
| The same, no-op | 0.82 s | 0.46 s | 0.54 s |
| 1 GiB in four files, fresh | 4.8 s | 0.47 s | 1.8 s |

- **Small files, fresh:** the kernel's work creating and writing files dominates. Of user time,
  `memcpy` takes 14% (the sender's encoder, the receiver's buffered reads), zstd 13% (5% of it the
  sample that decides whether to compress), XXH3 frame checks 12% (both ends), and the allocator
  about 15% before mimalloc.
- **No-op:** the allocator, then per-entry work in the sender's scan: std's `ReadDir` makes a
  `CString` per entry, each name is copied twice, and paths are joined.
- **Large files:** XXH3 takes 71% of user time, since every frame is hashed at both ends; `memcpy`
  in the receiver's read path 14%.

Those are the next places to cut; the backlog lists them.

## How to measure

- **Corpus:** 100,000 files in 1,000 directories of 100, 1–16 KiB each, from a fixed seed. Keep it
  on disk: `/tmp` on freya is RAM.
- **Per-end system calls:** trace each end on its own, the server through `--rsync-path`:

  ```bash
  strace -f -c -b execve -o client.txt xs-rs -a -e tests/fakessh.sh --rsync-path="strace -f -c -o server.txt xs-rs" src/ fake:$PWD/dst/
  ```

  `-b execve` detaches the client's trace from the spawned server. `strace -f -k` on one end
  shows each call's callers.
- **Profiles:** `perf record -g -e cycles:u` on neo, the Pi 5; freya has no `perf`.
- **Timing:** alternate the two builds, fresh then no-op, for at least 10 rounds and compare
  medians. On freya, run through `systemd-run --user` so the shell's low priority does not apply,
  and expect noise from the encodes.
