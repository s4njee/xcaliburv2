# Compression progress benchmark

The [benchmark runner](../bench/xc_progress.py) compares `--progress=auto`
against `--progress=never` with stderr attached to a 104-column Linux
pseudo-terminal in both cases. It builds deterministic input sets beforehand,
warms each case once, then alternates modes. The launcher reports the
compressor's peak resident memory through `wait4` without inheriting the
Python fixture generator's memory high-water mark. Terminal latency is
measured from launch to the first byte of the initial progress frame.

```sh
cargo build --locked --release
python3 bench/xc_progress.py --mib 64 --small-files 4096 --repeat 5 --format tar.zst
python3 bench/xc_progress.py --mib 256 --small-files 4096 --repeat 3 --format tar.zst
```

### Example run on Linux x86-64

Throughput and render overhead use median wall times. RSS is the highest
observed across repeats with progress enabled. Small changes of either sign
can be timing noise and are not a speedup or regression claim.

| Corpus | Payload | Throughput off → on (MiB/s) | Peak RSS on (MiB) | First progress (ms) | Wall-time change |
| --- | ---: | ---: | ---: | ---: | ---: |
| One repetitive file | 64 MiB | 3134 → 3085 | 11.2 | 3.37 | +1.6% |
| 4096 small files | 16 MiB | 15.4 → 15.4 | 12.6 | 3.24 | +0.2% |
| Repetitive and random files | 64 MiB | 2077 → 2080 | 11.2 | 2.98 | −0.2% |
| One repetitive file | 256 MiB | 3894 → 3836 | 11.2 | 2.91 | +1.5% |
| Repetitive and random files | 256 MiB | 2509 → 2493 | 11.0 | 3.39 | +0.6% |

The many-file case is consistent with traversal and per-file overhead, but
the benchmark does not attribute time to individual operations. Quadrupling
the fixed-entry-count workloads did not materially raise
peak RSS for tar.zst creation on this host. This is evidence for that writer
and corpus, not a bound for all codecs or decoders.

## Native streaming size sweep

[The sweep](../bench/streaming.py) exercises plain tar and gzip, bzip2, xz,
and Zstandard in both binaries. It covers tar creation, listing and
filesystem extraction, plus `xc` raw compression/decompression and
`xct` comparison, extraction to stdout, and plain tar deletion as a filter.

```sh
cargo build --locked --release
python3 bench/streaming.py --sizes 16 64 --repeat 2
python3 bench/streaming.py --sizes 64 256 --codecs none zst --volumes --repeat 2
```

Each run uses the same two entry names and a larger deterministic payload
with half repetitive and half pseudorandom bytes in each MiB. The command
uses `-` for archive input or output and the harness redirects those
descriptors to files. `xct --no-seek` forces sequential reads even when the
harness supplies a regular file. This isolates the archive path from the
throughput of a separate pipeline producer. Progress is disabled. SHA-256
checks of extracted and decoded data, plus listing checks, run outside the
timing. Throughput counts uncompressed payload MiB per wall-clock second.
Peak RSS is the largest reading across repeats and is reported by Linux
`wait4`. It does not include filesystem page cache or another process
in a pipeline. [Linux resource accounting](https://man7.org/linux/man-pages/man2/getrusage.2.html).

### Measured result

The [16-to-64 MiB data](streaming-baseline.tsv) has 49 paired paths.
The [64-to-256 MiB data](streaming-large-baseline.tsv) has 23 paired paths
for plain tar and Zstandard plus named GNU volumes with an 8 MiB target
per volume. Both used release binaries on Linux x86-64 (Ryzen 9 7900X)
with scratch files on tmpfs. The throughput values are for this host and
input mix, not storage-device benchmarks.

| Native codec | Highest peak RSS at 64 MiB | Largest RSS increase from 16 to 64 MiB |
| --- | ---: | ---: |
| Plain tar | 6.95 MiB | 0.41 MiB |
| gzip | 7.77 MiB | 0.18 MiB |
| bzip2 | 12.06 MiB | 0.35 MiB |
| xz | 98.98 MiB | 0.09 MiB |
| Zstandard | 10.64 MiB | 0.32 MiB |

The largest peak and largest increase need not come from the same
operation. The xz writer at its default preset is the most memory-heavy
native path in the sample, but its peak stayed near 100 MiB at both
sizes. In the 64-to-256 MiB sweep the largest increase was 0.25 MiB.
`xct --delete -f -` stayed near 3 MiB, and named-volume extraction
went from 3.08 to 3.15 MiB.

## Seekable tar.zst

`xc create` writes a `.tar.zst` as independent frames with a seek table
([browsing](browsing.md#seekable-tarzst)). Each frame starts without
history, which costs ratio, and more so at higher levels with their larger
windows. The frame size therefore grows with the level, and fewer threads
compress larger frames, to keep compression memory within a budget: 2 GiB,
or half the memory the process may use (its cgroup limit, else physical
memory) when that is smaller. `-T/--threads` and `--memory-limit` override
both, and `-v` prints the plan.

| Level | Frame | Threads on 32 processors | In a 512 MiB container (256 MiB budget) |
|---|---:|---:|---|
| 0–5 | 16 MiB | 32 | 3 threads |
| 6–12 | 32 MiB | 21 | 1 thread |
| 13–18 | 64 MiB | 10 | 1 thread |
| 19 | 64 MiB | 9 | 1 thread |
| 20 | 64 MiB | 6 | 1 thread, 32 MiB frames |
| 22 | 64 MiB | 2 | 1 thread, 16 MiB frames |

The plan's estimate is fitted to [peak RSS](../bench/results/seekable-memory.txt)
on incompressible input, the worst case, and is above every measurement:
one thread holds two frames, its compressor and about 24 MiB of the rest of
xc; more threads hold about four queued frames plus, per thread, two frames
and a compressor. The compressor is about 24 MiB up to level 12, 48 MiB at
13–18, 64 MiB at 19, and grows with the window above that: 779 MiB measured
at level 22 with 64 MiB frames. At level 19, four threads peaked at
991 MiB against an estimate of 1,024 MiB. Smaller frames change the archive's
bytes (not its contents), so a reproducible archive needs the same limit.

Measured under `systemd-run --user --scope -p MemoryMax=512M -p
MemorySwapMax=0`, a 2 GiB create at level 3 stayed near 150 MiB of
anonymous memory; the rest of the cgroup was page cache, which the kernel
reclaims. An archive written to tmpfs is different: its pages count against
the cgroup and cannot be reclaimed without swap, so write large archives to
disk in a small container.

[The measurements](../bench/results/seekable-frames-csearchv3.txt) compress
the first 2 GiB of a 12.7 GB source-tree tar on a 32-processor Linux host,
against one `zstd -T0` stream of the same level:

| Level | Frame | Size against one stream | xc time | `zstd -T0` time | xc peak RSS | `zstd -T0` peak RSS |
|---|---:|---:|---:|---:|---:|---:|
| 3 | 4 MiB | +3.0% | | | | |
| 3 | 16 MiB (default) | +0.25% | 2.5 s | 0.6 s | 213 MiB | |
| 9 | 16 MiB | +1.9% | | | | |
| 9 | 32 MiB (default) | +0.8% | 2.3 s | 1.6 s | 697 MiB | 507 MiB |
| 19 | 16 MiB | +5.2% | | | | |
| 19 | 32 MiB | +2.7% | | | | |
| 19 | 64 MiB (default) | +1.4% | 64.9 s | 62.1 s | 1.6 GiB | 1.9 GiB |

xc's times include building the tar around the slice. The slice is unusually
repetitive (it compresses 14× at level 3). On the whole tree, 1,818,242
entries written by `xc create` at level 3, the seekable file was 2,925,561,065
bytes against 2,924,845,973 for one `zstd -3 -T0` stream of the same tar:
0.02% larger.

Reading the last member of that archive:

| Command | Time |
|---|---:|
| `tar --zstd -xOf` | 4.0 s |
| `xc cat`, first time (builds and caches the index) | 5.1 s |
| `xc cat`, index cached | 0.22 s |

Since then the cached index ends in a table of names, so `xc cat` reads only
the records of the members it was asked for, and not the other 357 MB.
Building the index decodes every frame here, because a tree of small files
has a header in every frame; that now happens on up to four threads.
Measured on 2026-12-23 on a busy 10-core Mac, with an archive of 1,800,000
small files made for this (3.0 GB of tar, 75 MB compressed):

| `xc cat` of the last member | Before | Now |
|---|---:|---:|
| first time | 4.0–5.0 s | 2.4–4.0 s |
| index cached | 0.5–0.7 s | 0.01 s |

`--frame-size` changes how much has to be decoded for a member, and
`--no-seekable` writes one stream, which is a little smaller but has to be
decoded from its start and is compressed on one thread.

## Next to other programs

`xc/bench/scoreboard.py target/release/xc` runs common jobs with xc and with every other program for
them that is installed: tar with zstd, gzip and pigz, bsdtar, 7z, age and b3sum. The programs take
turns and the fastest of the runs counts. For one Mac with 10 processors on 2026-12-24, busy with other
work, on 256 MiB in 20,000 small files and a few large ones, the best of 3:

| Job | xc | tar with zstd or gzip | bsdtar |
|---|---:|---:|---:|
| Create .tar.zst, level 3 | 1.09 s | 0.72 s | 11.98 s |
| Create .tar.gz | 1.40 s | 10.34 s | |
| Extract .tar.zst | 2.54 s | 3.81 s | 4.37 s |
| Extract .tar.gz | 2.43 s | 4.26 s | 4.09 s |

A pull request that changes xc also compares it with the xc before it, on the same computer, and fails
when one of these four takes over 15% longer (`.github/workflows/xc-speed.yml`).

## Repetitions far apart

`xc create --long` lets zstd look 128 MiB back, instead of at most one frame. Like `--no-seekable` it
writes one stream, so reading a single file decodes what is before it. Every reader of zstd takes a
window of this size without an option. Measured on 2026-12-24 with zstd 1.6 and xz 5.8 on 8 threads, on
1.6 GB of source code of Rust packages, of which 22% are copies of other files, and 1.5 GB of programs
from Homebrew, of which 3% are. Sizes in MB:

| Setting | Source | Programs |
|---|---:|---:|
| zstd -3, with `--long=27` | 231, 156 | 377, 311 |
| zstd -9, with `--long=27` | 179, 139 | 330, 276 |
| zstd -19, with `--long=27` | 149, 120 | 281, 229 |
| zstd -19 `--long=31` | 114 | 227 |
| xz -9 | 131 | 219 |

Decompression took as long as without it, and compression up to 1.3 s more at levels 3 and 9 and 20%
more at 19. A window of 2 GiB (`--long=31`) saves 1% to 5% more at 19, but other programs refuse it
without an option.

Two other ideas were measured on the same files, and are not in xc:

- **Members sorted by type, then name.** The source got 3% to 7% smaller with zstd and xz, and the
  programs 1% to 5% larger.
- **Copies of whole files as hard links.** The source got 13% to 20% smaller, and the programs at most
  2%. `--long` saves more, and restores separate files.

## Compression on several threads

gzip, bzip2, xz, bzip3 and LZ4 cut the input into blocks, compress them on several threads, and join them
into one ordinary stream, which any tool reads. The output is the same for any number of threads.

| Format | Block | What a block costs |
|---|---|---|
| gzip | 256 KiB, with the 32 KiB before it as a dictionary, as pigz does | a few bytes |
| bzip2 | bzip2's own, four to a thread | the last of the four can be partly empty |
| xz | three dictionaries, as `xz -T` cuts them: 24 MiB at level 6 | the history at its start, and 142 to 1,058 MiB of memory for a thread at levels 6 to 9 |
| bzip3 | bzip3's own; decoding also runs on several threads | nothing |
| LZ4 | 4 MiB | the 64 KiB before it, where matches could have been |

Each thread needs its memory, so xz and bzip3 use fewer threads at high levels to stay in the budget
described above. At level 9 xz has one thread in 2 GiB; `--memory-limit 8G` gives it more. Where not
even one block fits, xz makes the blocks smaller, which changes the output.

Measured on 2026-12-23 with `xc compress` on the first 256 MiB of a tar of crates' sources, on a
10-core Mac (macOS, M1 Max) that was doing other work too. The stock tools have one
thread, except `xz -T8`.

| Format | 1 thread | 8 threads | Size | Stock tool |
|---|---:|---:|---:|---|
| gzip | 1.7 s | 0.22 s | 32,061,353 | `gzip`: 3.1 s, 31,968,774 |
| bzip2 | 18.5 s | 2.6 s | 23,361,412 | `bzip2 -6`: 23,199,690 |
| xz | 30.2 s | 6.0 s | 14,004,440 | `xz -T8`: 5.8 s, 14,004,528 |

256 MiB are only 11 blocks for xz. On the whole 645 MB it used 6.5 processors. pigz was not at hand to
compare with, and bzip3 is not measured.

## Many small files

Measured on 2026-12-23 in a Linux container (aarch64, glibc) on a 10-core Mac: creating an archive of
46,715 source files, 645 MB as a tar. Each time is the median of nine runs. The bytes written did not
change.

| Archive | Before | xc | GNU tar |
|---|---:|---:|---:|
| `.tar` | 1.39 s | 0.83 s | 0.69 s |
| `.tar.zst` | 1.18 s | 0.77 s | |

Before, xc looked up the owner's and the group's name for every file. That costs more on a system that
gets its accounts from a network or from systemd than it did here. It also wrote each header, file and
padding separately. Opening files ahead on two to four threads made this slower on Linux, and only a
little faster on macOS, so xc doesn't.

## Estimates

`xc create --dry-run` compresses pieces from all over the input with the codec you chose, compares each
with zstd level 1 on the same piece, and takes many more pieces with level 1 alone. Measured on
2026-12-23 on a 10-core Mac with archives of source code (645 MB), the Rust libraries (703 MB on disk)
and the Rust documentation (923 MB on disk). The numbers say how far the estimate was from the real size:

| Codec | Source | Programs | Documentation |
|---|---:|---:|---:|
| gzip 6 | -1.6% | -0.4% | -0.3% |
| bzip2 6 | -0.4% | -1.3% | -5.6% |
| zstd 3 | +1.5% | +1.6% | +3.5% |
| zstd 9 | -3.4% | +1.5% | -8.4% |
| zstd 19 | +0.7% | +3.1% | +5.3% |
| xz 3 | -4.8% | +2.4% | -5.9% |
| xz 6 | -1.5% | +4.6% | -0.2% |

The pieces depend on how much time there is, so a second estimate can differ by a few percent. All real
sizes were within the range that xc gives. Its times are rough. While other
work kept the machine busy, most were between half of what the archive then took and twice as much, and
archives that took a few seconds could take three times the estimate. `codec::calibrate` took 1.7 s for six zstd levels on 64 MiB.

`xc create --budget TIME` measures levels of the archive's codec on up to 80 MiB from all over the
input, faster ones first, and stops at the first that is too slow. It uses the one with the smallest
result that fits, with 15% to spare. With `--dry-run` it shows what zstd, xz, bzip2 and gzip could do.
Measured on 2026-12-24 on the same Mac, with 446 MB of compiled libraries and 271 MB of the Go
distribution, while other work kept every core busy (a load above 100 on 10 cores):

| Budget | zstd | xz | gzip |
|---|---:|---:|---:|
| 5 s, libraries | 4.7 s, 118 MiB | 5.2 s, 107 MiB | 3.3 s, 143 MiB |
| 20 s, libraries | 26.9 s, 109 MiB | 21.3 s, 101 MiB | 3.6 s, 143 MiB |
| 5 s, Go | 5.0 s, 56 MiB | 4.4 s, 54 MiB | 2.7 s, 65 MiB |
| 20 s, Go | 15.1 s, 55 MiB | 16.5 s, 48 MiB | 2.4 s, 65 MiB |

With xz and zstd, three of the eight took longer than allowed, by 4%, 6% and 34%: xc can't know what
other programs will do. Sizes were within 6% of what it said. A budget of 1 s is too short for more than a
few hundred MB, and then xc uses the fastest level and says so.

## Extraction

Measured on 2026-12-23 on a 10-core Mac (macOS, APFS on the internal SSD) that was doing other work
too. Each time is the median of three runs into an empty folder, against the system's `tar -xf`
(bsdtar). The files are crates' sources and, for the last row, random bytes.

| Archive | Files | Before | xc | `--keep-partial` | bsdtar |
|---|---|---|---|---|---|
| 645 MB `.tar` | 46,715 | 12.2 s | 3.3 s | 5.2 s | 6.0 s |
| the same as `.tar.zst` | 46,715 | | 3.4 s | 5.5 s | 5.7 s |
| 2.2 GB `.tar` | 130,232 entries | | 10.2 s | 14.9 s | 16.7 s |
| 2.4 GB `.tar` | 6 | | 0.8 s | 0.8 s | 1.8 s |

"Before" is one run of the version that staged and renamed every file. Three things changed. The
folder of the last file stays open, instead of opening every folder on the way to each file. An empty
destination is filled by moving complete folders into place at the end. And up to four threads write
files of at most 256 KiB, which costs more processor time in total; more threads were slower in a
separate trial of creating files. `--keep-partial`, and a destination that is not empty, use one
thread. Linux has not been measured yet.

## Measured tar settings

`xc help levels` and `xc help presets` use results from the
[csearchv3 codec sweep](../bench/results/codecs-csearchv3.csv). The sweep encoded the same
12.67 GB tar and timed the codecs, not the file walk or xc's seekable tar writer.
The ratio is the input size divided by the compressed size.

`--fast`, `--balanced` and `--smallest` choose these levels:

| Format | `--fast` | `--balanced` | `--smallest` |
|---|---|---|---|
| `.tar.zst` | 3: 4.44×, 3.6 s | 9: 4.76×, 9.8 s | 19: 4.96×, 318.5 s |
| `.tar.xz` | 1: 4.53×, 38.5 s | 6: 4.89×, 110.1 s | 9: 4.99×, 267.0 s |
| `.tar.bz3` | 8 MiB: 5.00×, 338.2 s | 16 MiB: 5.06×, 364.1 s | 32 MiB: 5.11×, 375.1 s |
| `.tar.gz`, `.tar.bz2`, ZIP, 7z | 1 | 6 | 9 |
| RAR | 1 | 3 | 5 |

zstd and xz ran on 32 threads there. The bzip3 figures are raw streams on one thread, before xc
compressed bzip3 on several, and need `experimental-bzip3`. The defaults are the balanced levels,
except 3 for zstd.

The others, with `xc compress` on the 256 MiB of sources used
[above](#compression-on-several-threads) and ten threads:

| Format | `--fast` | `--balanced` | `--smallest` |
|---|---|---|---|
| gzip | 5.3×, 0.8 s | 8.4×, 0.2 s | 8.5×, 0.5 s |
| bzip2 | 9.4×, 2.2 s | 11.5×, 2.5 s | 12.1×, 3.6 s |

## Manifest creation overhead

The [manifest benchmark](../bench/xc_manifest.py) alternates otherwise identical
creates with and without `--manifest`. It reports the median paired difference
in user and system CPU time per decimal GB of logical input. A warmup pair is
excluded from timing. Stock `b3sum` checks both digests and the warmup archive
produced without `--manifest`.

```sh
cargo build --locked --release -p xc-cli --bin xc
python3 xc/bench/xc_manifest.py --threads 2 --mib 2048 --repeat 7 --check
```

By default the benchmark tests a sparse file and a deterministic incompressible
file. Use `--directory` to select the filesystem for both the input and staged
output. `--check` exits unsuccessfully if any selected case reaches or exceeds
the backlog target of 0.100 CPU-seconds per GB.

### 20 GiB members with parallel BLAKE3

On the Ryzen 9 7950X, `xc create` wrote zstd level 3 archives on ext4 NVMe
with `--threads 4` and CPU affinity limited to four physical cores. Each
fixture was a single 20 GiB file. The incompressible fixture contained
deterministic pseudorandom data. The sparse fixture contained two short
extents. The figures use total extra user and system CPU seconds per decimal
GB of logical input. The earlier implementation was measured in one pair per
fixture. The parallel implementation was measured in one incompressible
pair and three sparse pairs, using the median for the sparse result.

| 20 GiB fixture | Earlier extra CPU-s/GB | Parallel extra CPU-s/GB | Target |
| --- | ---: | ---: | ---: |
| Incompressible | 0.3862 | 0.4976 | < 0.100 |
| Sparse | 0.0678 | 0.1258 | < 0.100 |

Stock `b3sum` matched both the member digest and the archive-prefix digest
for each parallel run's verification fixture. A thread trace showed two zstd
workers and two BLAKE3 workers at `--threads 4`. The archives at thread limits
of one, two, and four were byte-identical in a separate 72 MiB test, which
also confirmed one forward read of the input.

## Manifest hash throughput

These rates use `xc manifest --hash` on an uncompressed tar with one 256 MiB
member on an AMD Ryzen 9 7950X. The archive was cached and each run used one
logical CPU. Results are medians of five runs after warmup with an optimized
release build and link-time optimization disabled. Throughput is decimal
archive GB per wall second and includes hashing both the stored archive and
the decoded member.

| Manifest algorithms | Archive GB/s | CPU-seconds/GB |
| --- | ---: | ---: |
| BLAKE3 | 1.709 | 0.577 |
| SHA-256 | 0.897 | 1.101 |
| SHA3-256 | 0.176 | 5.651 |
| SHA-512 | 0.276 | 3.602 |
| All four in one scan | 0.099 | 10.008 |

To repeat the measurement, create an uncompressed tar from one 256 MiB file.
Run `xc --no-config --progress=never manifest sample.tar --hash ALGORITHM`
with stdout redirected to `/dev/null` and pin the process to one CPU. Measure
elapsed time and the sum of user and system CPU time. Divide the archive size
by elapsed time for throughput.

## Resource limits and test scope

These fixed-entry-count sweeps check whether process memory grows with
payload size. They do not establish constant memory as the number of
files grows. Writers keep traversal metadata, and readers can allocate
for extension headers, sparse maps, and link bookkeeping. Ordinary
payload copying uses 64 KiB chunks, while archive writers and readers
use the codec's buffers and state. Creating to a named destination
adds a temporary file for publication, not an in-memory copy. Named
tar mutation copies indexed record spans and can grow in memory with
member count. The pipe delete filter instead buffers one output record
and a bounded metadata prefix, not the member body. On native
reads the XZ decoder has a 256 MiB liblzma memory limit and the Zstandard
decoder rejects windows larger than 128 MiB. Those caps are codec
settings, not caps on the entire process's RSS.

Regression fixtures reject truncated native codec footers on both raw
and tar inputs, a bad Zstandard checksum, oversized decoder windows, and
a PAX header larger than the parser limit. Named raw decompression does
not replace or publish an output on those decoder failures. External
filters, ZIP, 7z, and RAR are not included in the native streaming
sweep. Seekable backends use different memory and staging strategies,
as described in [the backend notes](container-backends.md).
