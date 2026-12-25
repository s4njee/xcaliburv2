# Performance

xxbackup compared with restic and borg on the same computer and data. In short, on 2026-12-24:

- **A first backup takes 1.8 to 2.6 times as long as restic's**, and 0.3 to 0.8 times as long as borg's.
  The goal is to be 1.5 times as fast as restic (plan.md §8.1), so this goal is missed.
- When nothing or little changed it is slower than restic, by 0.3 to 1.7 s. About 1.1 s of every command with
  a password is scrypt, which makes guessing passwords slow. It also accounts for 256 MiB of the memory.
- Restoring many small files is 2 to 9 times as fast as with restic, and large files 1 to 1.7 times slower.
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
| First backup | 2.37 s, 264 MiB | 1.27 s, 160 MiB | 3.53 s, 73 MiB |
| Nothing changed | 1.40 s, 265 MiB | 1.05 s, 75 MiB | 0.92 s, 73 MiB |
| 1% of the files changed | 1.45 s, 264 MiB | 1.08 s, 83 MiB | 0.96 s, 73 MiB |
| Restore | 2.33 s, 264 MiB | 4.82 s, 132 MiB | 2.53 s, 73 MiB |
| Read and check all | 2.22 s, 264 MiB | 1.03 s, 72 MiB | 1.88 s, 73 MiB |
| Repository | 0.07 GiB | 0.06 GiB | 0.05 GiB |

### photos: 205 files, 0.96 GiB

| | xxbackup | restic | borg |
|---|---:|---:|---:|
| First backup | 4.99 s, 489 MiB | 2.17 s, 290 MiB | 8.03 s, 77 MiB |
| Nothing changed | 1.16 s, 264 MiB | 0.70 s, 69 MiB | 0.23 s, 73 MiB |
| 1% of the files changed | 1.23 s, 265 MiB | 0.79 s, 73 MiB | 0.27 s, 73 MiB |
| Restore | 2.28 s, 264 MiB | 2.25 s, 160 MiB | 5.97 s, 73 MiB |
| Read and check all | 2.42 s, 264 MiB | 1.92 s, 92 MiB | 6.48 s, 73 MiB |
| Repository | 0.96 GiB | 0.96 GiB | 0.96 GiB |

### image: 1 files, 1.00 GiB

| | xxbackup | restic | borg |
|---|---:|---:|---:|
| First backup | 6.48 s, 319 MiB | 2.49 s, 216 MiB | 8.53 s, 73 MiB |
| Nothing changed | 1.12 s, 265 MiB | 0.75 s, 67 MiB | 3.41 s, 73 MiB |
| 1% of the files changed | 4.00 s, 265 MiB | 2.26 s, 70 MiB | 3.47 s, 73 MiB |
| Restore | 3.38 s, 264 MiB | 1.96 s, 163 MiB | 5.40 s, 82 MiB |
| Read and check all | 2.01 s, 264 MiB | 1.83 s, 89 MiB | 5.35 s, 74 MiB |
| Repository | 0.59 GiB | 0.59 GiB | 0.58 GiB |

### mail: 25,000 files, 0.15 GiB

| | xxbackup | restic | borg |
|---|---:|---:|---:|
| First backup | 2.90 s, 265 MiB | 1.60 s, 180 MiB | 5.43 s, 73 MiB |
| Nothing changed | 1.59 s, 265 MiB | 1.06 s, 72 MiB | 1.22 s, 73 MiB |
| 1% of the files changed | 1.67 s, 264 MiB | 1.10 s, 108 MiB | 1.33 s, 73 MiB |
| Restore | 1.79 s, 264 MiB | 6.45 s, 178 MiB | 2.82 s, 73 MiB |
| Read and check all | 2.89 s, 264 MiB | 1.10 s, 72 MiB | 2.93 s, 73 MiB |
| Repository | 0.13 GiB | 0.10 GiB | 0.09 GiB |

### small: 250,000 files, 0.23 GiB

| | xxbackup | restic | borg |
|---|---:|---:|---:|
| First backup | 12.69 s, 455 MiB | 7.09 s, 195 MiB | 38.16 s, 193 MiB |
| Nothing changed | 5.20 s, 265 MiB | 4.01 s, 149 MiB | 10.56 s, 144 MiB |
| 1% of the files changed | 5.49 s, 286 MiB | 4.22 s, 153 MiB | 11.20 s, 144 MiB |
| Restore | 6.86 s, 585 MiB | 62.78 s, 272 MiB | 18.43 s, 73 MiB |
| Read and check all | 11.55 s, 363 MiB | 1.88 s, 144 MiB | 20.02 s, 138 MiB |
| Repository | 0.65 GiB | 0.26 GiB | 0.20 GiB |

`changed` reads all of the disk image again, as borg does too, because one of its blocks changed.

## Where the time of a first backup goes

This is not settled. New chunks are read again, checked and added to the tar of a part, which is a temporary file.
When it is full it is compressed to a second one, encrypted to a third one and copied to the repository.
Less than two of ten processors are busy, so most of the time is spent waiting. Two experiments on the Mac show
what does not explain it:

| Change, neither of which was kept | First backup |
|---|---|
| Compress, encrypt and hash in one pass | 7% faster |
| Keep the tar in memory, with 7 GiB of large files | 26 s instead of 30 s, but 1.4 to 3.5 GiB of memory |

These 7 GiB also needed 740 to 820 MiB of memory as the program is now, more than the 512 MiB that §8.1 allows.

## Not measured

The budgets for 100 GiB, 1M files, 10M files and 1 TiB on S3, the reference computer, and cold caches.
