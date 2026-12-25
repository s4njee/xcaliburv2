# Performance

xxbackup compared with restic and borg on the same computer and data. In short, on 2026-12-24:

- **A first backup takes 1.4 to 1.8 times as long as restic's**, and 0.2 to 0.6 times as long as borg's.
  The goal is to be 1.5 times as fast as restic (plan.md §8.1), so this goal is missed. The table shows source
  files as faster than with restic, but restic needed 1.27 s for them in two earlier runs, not 2.93 s.
- When nothing or little changed it is up to 1.1 s slower than restic in most cases. About 1.1 s of every
  command with a password is scrypt, which makes guessing passwords slow. It also accounts for 256 MiB of
  the memory.
- Restoring many small files is 1.7 to 10 times as fast as with restic. Large files take up to 1.9 times as long.
- Repositories of very small files are larger, 2.5 times restic's here: each file keeps a tar header that
  stock tools can read.

## How it was measured

`scripts/bench/run.sh DIRECTORY 0.25` with a release build. Each time is the median of three runs with files in
the page cache. Memory is the peak of one process. All three encrypt. restic compresses with its default,
the others with Zstandard 3. The data is generated and always the same: see `scripts/bench/corpus.py`.

This was a Linux arm64 container with 10 processors and 8 GB on a Mac that did other work too, so small
differences mean nothing. **It is not the reference computer** of plan.md §8.1, a 16-core x86-64 PC. There
the encryption can use instructions (AVX2) that have no counterpart in this build for arm64.

## Results

```text
xxbackup 0.0.1
restic 0.18.0 compiled with go1.24.4 on linux/arm64
borg 1.4.0
Linux 7.0.14-linuxkit aarch64
```

### source: 15,000 files, 0.09 GiB

| | xxbackup | restic | borg |
|---|---:|---:|---:|
| First backup | 2.05 s, 265 MiB | 2.93 s, 167 MiB | 3.66 s, 73 MiB |
| Nothing changed | 1.38 s, 265 MiB | 1.54 s, 72 MiB | 0.91 s, 73 MiB |
| 1% of the files changed | 1.43 s, 265 MiB | 0.85 s, 95 MiB | 0.95 s, 73 MiB |
| Restore | 2.95 s, 265 MiB | 4.89 s, 132 MiB | 2.57 s, 73 MiB |
| Read and check all | 2.33 s, 265 MiB | 0.79 s, 73 MiB | 1.92 s, 73 MiB |
| Repository | 0.07 GiB | 0.06 GiB | 0.05 GiB |

### photos: 205 files, 0.96 GiB

| | xxbackup | restic | borg |
|---|---:|---:|---:|
| First backup | 3.64 s, 517 MiB | 2.01 s, 283 MiB | 7.77 s, 76 MiB |
| Nothing changed | 1.13 s, 265 MiB | 0.72 s, 68 MiB | 0.23 s, 73 MiB |
| 1% of the files changed | 1.18 s, 265 MiB | 0.78 s, 72 MiB | 0.26 s, 73 MiB |
| Restore | 2.20 s, 265 MiB | 2.13 s, 182 MiB | 5.52 s, 73 MiB |
| Read and check all | 2.39 s, 265 MiB | 1.95 s, 94 MiB | 6.08 s, 73 MiB |
| Repository | 0.96 GiB | 0.96 GiB | 0.96 GiB |

### image: 1 files, 1.00 GiB

| | xxbackup | restic | borg |
|---|---:|---:|---:|
| First backup | 4.13 s, 394 MiB | 2.38 s, 247 MiB | 8.13 s, 73 MiB |
| Nothing changed | 1.04 s, 265 MiB | 0.72 s, 68 MiB | 3.36 s, 73 MiB |
| 1% of the files changed | 2.43 s, 265 MiB | 2.20 s, 77 MiB | 3.36 s, 73 MiB |
| Restore | 3.33 s, 265 MiB | 1.76 s, 183 MiB | 4.90 s, 84 MiB |
| Read and check all | 1.99 s, 265 MiB | 1.81 s, 92 MiB | 5.18 s, 73 MiB |
| Repository | 0.59 GiB | 0.59 GiB | 0.59 GiB |

### mail: 25,000 files, 0.15 GiB

| | xxbackup | restic | borg |
|---|---:|---:|---:|
| First backup | 2.23 s, 265 MiB | 1.57 s, 182 MiB | 5.46 s, 73 MiB |
| Nothing changed | 1.52 s, 265 MiB | 1.10 s, 72 MiB | 1.23 s, 73 MiB |
| 1% of the files changed | 1.56 s, 265 MiB | 1.15 s, 107 MiB | 1.31 s, 73 MiB |
| Restore | 1.65 s, 265 MiB | 6.59 s, 140 MiB | 2.94 s, 73 MiB |
| Read and check all | 2.77 s, 265 MiB | 1.13 s, 72 MiB | 2.93 s, 73 MiB |
| Repository | 0.13 GiB | 0.10 GiB | 0.09 GiB |

### small: 250,000 files, 0.23 GiB

| | xxbackup | restic | borg |
|---|---:|---:|---:|
| First backup | 11.06 s, 460 MiB | 7.54 s, 193 MiB | 56.48 s, 194 MiB |
| Nothing changed | 5.08 s, 265 MiB | 3.94 s, 150 MiB | 10.54 s, 144 MiB |
| 1% of the files changed | 5.74 s, 308 MiB | 6.04 s, 161 MiB | 10.92 s, 145 MiB |
| Restore | 7.16 s, 585 MiB | 71.20 s, 271 MiB | 19.21 s, 73 MiB |
| Read and check all | 11.31 s, 373 MiB | 2.08 s, 163 MiB | 19.83 s, 138 MiB |
| Repository | 0.65 GiB | 0.26 GiB | 0.20 GiB |


`changed` reads all of the disk image again, as borg does too, because one of its blocks changed.

## What made the first backup slow

With all files in memory, and without compression and encryption, it still needed 70% of its time. The limit was
the one thread that puts new content into parts. Three changes took 15 to 35% off, depending on the data:

- Files under 8 MiB had been hashed by the reading threads, and then twice more by this thread.
- One thread hashed a large file from start to end before any of it was stored. Now several hash while it reads on.
- Compressing, encrypting and hashing a part are one pass, with one temporary file less.

What is left: this thread still reads large content a second time and copies all of it into a temporary tar. With
7 GiB of large files the program needed up to 820 MiB of memory before these changes, more than the 512 MiB
that §8.1 allows, and this was not measured again.

## Not measured

The budgets for 100 GiB, 1M files, 10M files and 1 TiB on S3, the reference computer, and cold caches.
