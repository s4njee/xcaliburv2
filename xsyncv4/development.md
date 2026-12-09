# Development log

Changes to xs, and to the lab around it, made because of what the measurements showed. Each entry
says what the data showed, what was changed, where the change lives, and what has measured it since.
It is kept by hand, as part of the work, newest last. The experiments themselves are in
[experiments.md](experiments.md) (plan and progress) and the method in [strace.md](strace.md).

| Date | Change | Commit | Status |
|---|---|---|---|
| 2026-10-12 | Cap the adaptive compression level when the link stops being the limit | `e1f05b518049` | Merged |
| 2026-10-13 | Send a hard-linked file's data once | `8cc75bbdb801` | Merged |
| 2026-10-13 | A tunables build for experiments | `ddefa041364e` | Branch `tunables`, experiments only |
| 2026-10-14 | Cap concurrent large-file streams on a sender | `453704a64528` | Branch `tunables`; not adopted |
| 2026-10-18 | At most four receiving workers; reap the peer from 1 ms | `98b250569c69` | Branch `engine/receiver-defaults`; E6b passed, E6a pending |
| 2026-10-18 | Stop resolving every source directory's path on local copies | `dd6f5121d506` | Branch `engine/local-source-guard`; no time gain |
| 2026-10-19 | Keep enough parent directories open to stop walking paths from the root | `e51c1df1329a` | Branch `engine/dest-anchors`; T17 confirming |

## Engine changes

### 2026-10-12 · Cap the adaptive compression level (`e1f05b518049`, merged)

**The data.** In E3b, plain `-z` on the Pi sending `mixed-bimodal` trapped at zstd level 3 in two of ten
blocks: 18.0 and 16.6 s against 9.9 s, burning 61–68 s of CPU against 19 s for 6% fewer bytes. Level 1
fixed never did this (σ_d 0.008 against 0.235). The policy left level 3 only when transport writes
measured 64 MiB/s, and the Pi's own compressor threads held the link below that.

**The change.** The rate rule is kept, and a cap is added. When the writer has kept up with everything
produced for 16 MiB in a row, the level in force is more than this machine can sustain against this
link, so it steps down. Three earlier attempts were discarded, each for a measured reason (T2a among
them).

**Since.** T2b: equivalent where the cap has nothing to do, and the slow runs gone where it does (12
runs at 9.7–11.0 s against the old build's 13.8–18.6 s outliers). E3b-confirm: no trapped runs, σ_d
0.030 against 0.235. Merged on 2026-10-12 as the baseline.

### 2026-10-13 · Send a hard-linked file's data once (`8cc75bbdb801`, merged)

**The data.** E1r on `real-laikav2`: xs was 19–24% slower than rsync, 392 s against 316–330 s. rsync
`-H` sent 35,346 files and 36.7 GB; xs `-H` sent all 54,691 names and 45.3 GB, then linked them. Both
ran at link rate, so the whole difference was the 23% of extra bytes.

**The change.** The first name of a source inode that is transferred holds its data. A later name
with nothing at the destination is left off the transfer list and linked to the holder afterwards.

**Since.** E1r-laikav2-linked: the same 35,346 files and 36.8 GB as rsync; ratios 0.970 and 1.006,
where they had been 1.190 and 1.242. Merged on 2026-10-13 as the baseline.

### 2026-10-13 · A tunables build (`ddefa041364e`, branch `tunables`)

**Why.** Several leads (worker counts, queue sizes, block sizes) needed the engine's constants to be
varied without a rebuild per value. `XSYNC_TUNE` sets them at start, and `XSYNC_METRICS` writes each
end's stage timers and counters.

**Since.** E0c: equivalent to the release build at default values in all eight comparisons, so its
arms count as evidence. It is used for experiments only.

### 2026-10-14 · Cap concurrent large-file streams on a sender (`453704a64528`, not adopted)

**The data.** T1: with the Pi sending large mixed trees, xs was 3–4% behind rsync. One sending worker
closed the gap (T1b), but cost 13–61% on small files (T1c).

**The change.** `send_streams=N` lets at most N workers read large files at once, so the rest keep
working on small files.

**Since.** T1f: harmless and nearly useless. One stream gained 1.3% where one worker gained 3.5%; the
counters showed the other workers still competing with ssh for the Pi's four cores. Not adopted.

### 2026-10-18 · Receiver defaults (`98b250569c69`, branch `engine/receiver-defaults`)

**The data.** T1e: four receiving workers were faster than sixteen on freya, on a `small-real` no-op
(0.649) and a `small-opaque` fresh copy (0.955), and slower nowhere. N3 found the same on mars. E4g: a
1 ms check for the peer's exit was 10–13% faster on one-file transfers than the 25 ms poll.

**The change.** The receiving end caps its automatic workers at four (APFS already was). The wait for
the peer's exit starts at 1 ms and backs off to 25 ms.

**Since.** E6b (Mac ↔ mars, 720 of 720 samples valid): faster than its parent in 3 cells, by 12–15%,
equivalent in 1, slower in none, inconclusive in 16 (the Mac's noise). That meets the adoption rule
on that link. E6a, the same on neo ↔ freya, waits for that link.

### 2026-10-18 · Source guard on local copies (`dd6f5121d506`, branch `engine/local-source-guard`)

**The data.** strace of a local copy of `real-congress` on neo: 578,507 `readlinkat` calls, every one
failing. xs resolved the full path of every source directory (`std::filesystem::weakly_canonical`,
one `readlinkat` per component under musl) to keep a copy out of its own destination.

**The change.** When no source contains the destination and `-L` is off, no source directory can be
the destination except by the same inode, which a `stat` already checks, so the path is not resolved.

**Since.** Traced again: 18 calls. But psample by hand took 306 s against the parent's 301 s, so the
count moved and the time did not. It was not given its own confirmation, and rides in LC6 and the
planner's runs.

### 2026-10-19 · Parent-directory budget (`e51c1df1329a`, branch `engine/dest-anchors`)

**The data.** MA7: pulling psample onto the Mac, no setting recovered xs's deficit to rsync. The
engine's counters put the whole no-op in the scan phase, with 187 s of kernel CPU against rsync's 24 s.
`sample` on the receiving xs put most of it in `openat` from `destination_path_impl`: each destination
directory was opened by walking its path from the root. Retained parent descriptors were capped at
256 (the open-file limit over 8): 32 on macOS's default limit, 128 on Linux's. psample has 547,983
directories at a mean depth of 7.6, so that's about 4.2 million opens for a no-op.

**The change.** Raise a default soft open-file limit towards the hard one (at most 65,536), and allow
up to 8,192 retained parents. A limit set deliberately low is respected. The destination-scope tests
were updated for the larger budget.

**Since.** By hand, the same no-op pull: 29.3 and 36.6 s against the parent's 50.5 and 64.0 s and
rsync's 50.0 and 51.6 s, with `openat` samples down 68%. T17 is confirming it with paired blocks:
MA8 (the Mac pull, no-op and 1% update) and LC12 (Linux local copies to the T5, fresh and no-op).

## Lab changes the data called for

- **2026-10-12 · Trim the scratch drive before every run.** freya's QLC drive fell from 3,000 to 155 MB/s
  within a day of write-and-delete cycles, and made fresh copies to freya noisy (σ_d up to 0.53). The
  helper gained `trim-scratch`, and the agent calls it at the start of each run.
- **2026-10-12 · Refuse a host whose ext4 is still initialising.** For minutes after a reformat,
  `ext4lazyinit` made writes several times slower. Preflight now refuses the host. It caught the T5
  on 2026-10-18.
- **2026-10-14 · Look up each peer's address once per run.** On the Wi-Fi pair, orion's multicast DNS
  sometimes took 5 s to answer, adding 5 or 10 s to 31 of 288 samples. The agent now resolves each
  peer once and checks the host key by name.
- **2026-10-18 · Verify local copies against the source's manifest.** LC1's first block was voided with
  no detail, because the T5 side's manifest had no file listing. Local links now verify against the
  sender's manifest, and a failed check reports its error output.
- **2026-10-18 · Estimate run time per corpus, not per link.** The planner's first estimate put a ten-hour
  psample run at 0.4 hours, because the link had last run small trees. Pace is now measured per link
  and corpus.
