# Performance research: memory and CPU in xs-rs

This document covers two targets that pull the same way.

- **Part I: many small files on the LAN.** The many-small-files benchmark in [benchmarks.md](benchmarks.md) sends `~/Projects/csearchv3` from freya to the MacBook Pro over 5 Gb/s Ethernet. The tree holds 1,345,908 files and 472,330 directories, 1.82M entries in all, 10.5 GiB. xs-rs is about three times faster than rsync there, but its sender holds 6 to 60 times rsync's memory, its receiver holds 1.4 GB, and both grow with the tree.
- **Part II: a Raspberry Pi Zero 2 W over Wi-Fi.** It has 512 MB of RAM, four 1 GHz Cortex-A53 cores, a 2.4 GHz radio and a microSD card. There, memory decides whether a transfer finishes at all, and CPU decides how close it comes to the link's rate. Part II sets out the Pi as a target. It describes real-world scenarios sampled from `/mnt/raid6` and ends with epics for benchmarking and for tuning CPU and memory.

Rust is the only implementation under development, so everything here is about `rs/xs-rs`.

**Contents**

- Part I: Memory on the LAN
  - §1. What was measured
  - §2. The sender
  - §3. The receiver
  - §4. How rsync stays small
  - §5. Measured time series
  - §6. Changes S1–A2
  - §7. Guarding against regressions
  - §8. Suggested order
- Part II: The Pi Zero 2 W over Wi-Fi
  - §9. The target
  - §10. Where the Pi spends CPU
  - §11. Real-world scenarios from `/mnt/raid6`
  - §12. Epics PI-0 to PI-9
  - §13. Order of work
  - §14. PI-0 on a stand-in: first ceilings and baselines
  - §15. PI-2, first step: S1, R1 and R2
  - §16. PI-2, second step: S3, and what the sender holds besides listings
  - §17. PI-2, third step: the sender's allocator (M5)

# Part I: Memory on the LAN

On the csearchv3 runs the xs-rs sender peaked at **0.3 to 1.8 GB** of resident memory, and the receiver on the Mac at **1.4 to 1.5 GB**. rsync peaked at **26 to 64 MB**. xs-rs is about three times faster, but its memory grows with the size of the tree rather than the size of a window. This part explains where the memory goes, using the code and measurements, and lists the changes that would bring xs-rs down to rsync's order of magnitude without giving up speed.

## 1. What was measured

The sender's peak RSS is `ru_maxrss` of the child processes, recorded by `run.py` (`benchmarks.md` has the full table).

| run | xs-rs -az | rsync -az |
|---|---|---|
| initial copy, -j4 (2 runs) | 1507–1648 MiB | 29–49 MiB |
| initial copy, -j8 | 1568 MiB | |
| initial copy, -j16 | 1797 MiB | |
| no-op (3 runs) | 1162–1380 MiB | 60 MiB |
| delta, 13,459 changed files (2 runs) | 449–1122 MiB | 64 MiB |

The no-op and delta runs vary widely: 449 MiB against 1122 MiB on identical inputs. That spread is the first clue. Peak memory depends on a race between the sender's walk and the receiver's replies, not on any fixed cost.

The receiver on the Mac was measured later, by sampling `ps` every 2 s during the first old-vs-new receiver comparison (§5). It peaks at **1.4–1.5 GB** and never comes down.

## 2. The sender: every listing is kept until the receiver asks for it

### How a directory's entries live

`send_dir` (`transfer/sender.rs`) scans a directory, encodes its listing into a DIR frame, and then stores the scanned entries:

```rust
let sent = Arc::new(SentDir { dest_entries: entries, rel: rel.to_vec() });
dirs[id as usize] = Some(sent.clone());
```

The entry stays in `Sending::dirs` until the receiver's NEED for that directory arrives. `queue_need` then `take()`s it and hands it to the read tasks, which hold it until the needed files have been read. The receiver always sends a NEED, even an empty one, so nothing leaks. The question is how long entries wait.

The walk is far faster than the receiver. freya lists the tree from the ZFS ARC in a few seconds. The Mac generates (lstat, mkdir, compare) at fseventsd-limited speed for the whole run. The only brake on the walk is the 48 MiB outbox (`MAX_QUEUED`), and DIR frames are small and compressed. The receiver's reader also drains them without limit (§3). So the walk finishes long before the receiver has generated most directories, and nearly every `SentDir` in the tree is alive at once. In the no-op run the receiver is faster, NEEDs come back sooner, and fewer are alive at the peak. That is why those numbers vary.

### What one entry costs

`SourceEntry` (scan.rs) and its parts, measured with `size_of` on x86-64:

| type | inline bytes |
|---|---|
| `Attrs` | 168 (of which `XattrSet` 32 and `AclSet` 56, present even without `-X`/`-A`) |
| `EntryMeta` | 296 |
| `SourceEntry` | 344 |

Each entry also makes heap allocations:

| field | content | csearchv3 mean | malloc chunk |
|---|---|---|---|
| `meta.name` | the file name | 13 B | 32 B |
| `path` | full source path | 78 B | 96 B |
| `meta.output_source` | **the same full path again** | 78 B | 96 B |
| `meta.filter_source` | **the same full path a third time** | 78 B | 96 B |

`entry_from` fills all three path fields from the same `path` for every entry, whether or not `PF_OUTPUT` or filters were negotiated:

```rust
output_source: path.as_os_str().as_bytes().to_vec(),
filter_source: path.as_os_str().as_bytes().to_vec(),
...
let mut entry = SourceEntry { meta, path: path.to_path_buf(), also: Vec::new() };
```

That makes about **660 bytes per entry**, and 1.82M entries × 660 B ≈ **1.2 GB**. This matches the no-op peaks. On an initial copy, the 48 MiB outbox, per-worker read buffers and zstd contexts come on top, and with -j16 more of each. That accounts for 1.5–1.8 GB.

After the listing is encoded, the NEED path uses only `path`, `meta.size`, `meta.kind`, `meta.sum`, and `meta.attrs` for xattrs, ACLs and hard links. Encoding uses the rest, and that has already happened.

## 3. The receiver: listings are parsed eagerly and never freed

On the Mac the receiver's RSS climbs steadily for the whole run, to 1.4–1.5 GB (§5). The code shows three places where it grows with the tree.

**3a. The reader queues every DIR frame it reads, without limit.** `Lanes::dirs` is a plain `VecDeque<ParsedDir>`. The reader blocks only on DATA (`write_bytes <= QUEUE_MAX`, 16 MiB). DIR frames arrive before any DATA, because the sender sends data only after a NEED. So early in the run the reader parses the sender's whole walk into `ParsedDir { entries: Vec<EntryMeta>, .. }`, at 296 B plus the name for each entry, and it waits in memory for a worker to generate it. Children whose parent has not been generated go into `DirTable::waiting` instead. That map is unbounded too.

**3b. `RecvDir` is never dropped.** After generate, each directory's state goes into `DirTable::dirs[id]`. That state holds:

- `entries: Vec<EntryMeta>`;
- `existing: Vec<Option<Stat>>`, at about 80 B per entry;
- `dir_created`, `skipped`, `need`, `prefixes`, `delta_candidates`, `bases`.

`RecvDir::received` drops only the open directory handle when the last needed file lands:

```rust
self.need.remove(&idx);
if self.need.is_empty() {
    self.out = None;
}
```

The entry itself stays until the end. Two things keep it alive:

- **Arrival check.** `dir_arrived` uses "is `dirs[parent]` Some" to mean "the parent's generator has run".
- **Final completeness check.** The end-of-run check scans every `RecvDir` for a non-empty `need`.

So the receiver ends every run holding every listing in the tree, at roughly 420 B per entry, or about **750 MB** for csearchv3.

**3c. Directory finals are kept until the end.** Each directory pushes a `FinalDir { path: PathBuf, attrs: Attrs, .. }` so its mode and times can be set after everything inside it. That is about 470k × (168 + full destination path ≈ 128 + bookkeeping) ≈ **150 MB**, sorted and applied in one pass at the end.

## 4. How rsync stays at 30–60 MB

rsync 3.x (protocol ≥ 30) uses *incremental recursion*:

- The sender sends the file list in per-directory segments as it walks.
- It stays only a bounded number of segments ahead of the receiver's generator: the receiver tells it when to continue.
- Each segment is freed on both sides (`flist_free`) once all of its files are done.
- A `file_struct` is packed: about 40–80 bytes plus the basename, with optional fields (link target, rdev, checksum) present only when used. Directory names are stored once and shared.
- Directory mtimes are fixed when each directory's segment finishes, not in one pass at the end.

The memory is therefore O(window), not O(tree), and the window is a few thousand files.

xs-rs already has the right shape:

- per-directory listings;
- NEED as an explicit "done with this listing" signal;
- generation in parallel workers.

It lacks two things: a bound on how far ahead the listings may run, and a compact form for an entry once its listing is encoded or parsed.

## 5. Measured time series

Resident memory sampled every 2 s:

- freya: `VmRSS`/`VmHWM` from `/proc`;
- the Mac: `ps -o rss`.

The time series below are initial copies at -j4, with the old receiver and then the new one (direct creation and per-directory write batches; see benchmarks.md). Each row gives RSS in MiB at each tenth of the run.

| run | wall | host | peak | 10% | 20% | 30% | 40% | 50% | 60% | 70% | 80% | 90% | 100% |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| old receiver | 153 s | freya sender | 957 | 288 | 425 | 198 | 225 | 926 | 875 | 605 | 451 | 422 | 345 |
| | | Mac receiver | 1378 | 319 | 553 | 713 | 860 | 1298 | 1303 | 1223 | 1223 | 1333 | 1333 |
| new receiver | 133 s | freya sender | 380 | 195 | 197 | 184 | 136 | 130 | 171 | 173 | 250 | 209 | — |
| | | Mac receiver | 1480 | 288 | 390 | 505 | 618 | 742 | 976 | 1068 | 1227 | 1480 | 1224 |

Peaks over all 12 comparison runs, two rounds of -j2, -j4 and -j8 with each receiver, in MiB:

| | -j2 | -j4 | -j8 |
|---|---|---|---|
| sender, old receiver | 1102, 1073 | 956, 1324 | 1557, 1474 |
| sender, new receiver | 301, 945 | 379, 1285 | 1645, 1376 |
| Mac receiver, old | 1453, 1445 | 1378, 1408 | 1502, 1456 |
| Mac receiver, new | 1393, 1402 | 1480, 1485 | 1433, 1447 |

What this shows:

- **The receiver grows with the tree, not with time or bytes.** It rises nearly linearly as listings are generated and stays at its peak until the process exits. Its peak is 1.38–1.50 GB in every run, whichever receiver and worker count is used, because both keep every `RecvDir` (§3b) and every `FinalDir` (§3c). That is about 800 B per entry, more than the ~500 B estimated from struct sizes in §3b and §3c. The extra is likely the per-directory `HashSet`/`HashMap`s and the allocator's per-allocation overhead on macOS.
- **The sender's peak is a race, and it varies from run to run.** On identical inputs it ranged from 301 MiB to 1.65 GB, and more workers tend to push it up. The first new-receiver run (380 MiB) looked like a gain from faster NEEDs, but the second round reached 1285 MiB with the same setup. Within a run the sender's RSS also falls, from 926 MiB to 345 MiB. So `SentDir`s really are freed once NEEDed, and glibc returns the space. The problem is how many are alive at once, and nothing bounds that.
- **Neither number is bounded.** A tree twice the size doubles the receiver, and doubles the sender's worst case. On a 64 GB Mac this is harmless. On a NAS or a small VM receiving tens of millions of files, it is not.

## 6. Changes, in order of payoff for effort

Estimates are for csearchv3 (1.82M entries). The measurement for each is the sender's `ru_maxrss` and the receiver's peak `ps` RSS on the same matrix.

### S1. Stop storing the path three times (sender, small change)

- Keep `path` only.
- Fill `output_source` with the path's bytes only when `PF_OUTPUT` is negotiated, and `filter_source` only when filters, `--relative` or `--files-from` are in use. Otherwise leave them as empty `Vec`s, which allocate nothing.
- Better still, make them `Option<Box<[u8]>>` or derive them on demand from `path` at encode time, since `entry_from` builds them from `path` anyway.

**Saves about 190 B per entry: ~350 MB.** No protocol change.

**Done (ebee591e).** The sender keeps only `path` and encodes it into both wire fields. The sender's peak on csearchv3 did not move, because the walk-ahead sets it (§15).

### S2. Keep a compact record after encoding (sender, medium change)

Once the DIR frame is built, `SentDir` needs only what NEED and the read tasks use. Store a `SentEntry` instead of `SourceEntry`:

```rust
struct SentEntry {
    name: Box<[u8]>,  // 16 B + name; the path is the SentDir's path + name
    size: i64,
    kind: u8,
    extra: Option<Box<SentExtra>>, // sum, xattr/ACL/hard-link data: only when negotiated
}
struct SentDir { path: PathBuf, rel: Vec<u8>, entries: Box<[SentEntry]> }
```

Directories, symlinks and devices are never NEEDed for data. They can be dropped from `entries` (keeping an index map), or kept as name-only records.

**About 50 B per entry instead of 660: ~1.1 GB down to ~90 MB** even with no other change. No protocol change.

### S3. Bound the walk-ahead (sender, medium change; the real fix)

Count the entries in `SentDir`s that have been sent but not yet NEEDed. When the count passes a window, the walk workers wait on a condvar that `queue_need` signals; something like 256k entries or 32 MiB of `SentEntry`s would do. This turns the sender's memory into O(window).

- **Deadlock check.** The receiver sends a NEED for a directory once that directory is generated. Generation needs only the parent generated, and the sender walks parents first. The receiver's reader never waits on the sender's walk. So a bounded walk cannot deadlock, as long as the window is at least one directory's listing. A directory bigger than the window must be let through alone.
- **Speed check.** The receiver generates on the order of 10k entries/s here. A 256k-entry window is tens of seconds of lead, far more than it needs to keep its workers fed. The metric to watch is wall time on the no-op run, which is the run most sensitive to listing lead.

With S2 and S3 together, the sender lands around 50 MB here.

**Done (412e6d6c), without S2.** The window is 32k entries, counted until each listing's files have been read. It bounded the receiver as well: the stand-in's 400k-file copies went from 113–158 MiB to about 40. The sender's csearchv3 copy peak did not fall, because what sets it is glibc's retention of DATA buffers, not listings (§16).

### R1. Bound the reader's DIR intake (receiver, small change)

Charge each queued `ParsedDir` its entry count, as DATA is charged by `data_charge`. The reader then waits in `wait_lanes` when parsed-but-ungenerated entries pass a limit, for example 128k, just as it already waits on `QUEUE_MAX` for DATA.

The backpressure then flows through TCP to the sender's outbox, and from there (with S3) to the walk. It needs no protocol change.

There is one caveat. The reader also carries DATA, so a reader blocked on listings must not starve the writes the generator is waiting on. DATA only follows NEEDs, which follow generation, so the generator always makes progress. Even so, the limit should apply only to DIR frames, never block a DATA frame, and be tested with `-j1`.

**Done (5c52dc38, then ae2cca2c), with a change.** The limit is 32k entries. Holding the reader also holds the DATA behind it, and so every directory waiting for that data. As first built, R1 raised a Pi copy's peak instead of lowering it. The reader now waits only while no directory is waiting for files (§15).

### R2. Free a `RecvDir` when it is finished (receiver, medium change)

A directory is finished when both hold:

- `need` is empty;
- every child directory listed in it has been generated, which requires counting `T_DIR` entries and decrementing as each child's generate runs.

When it is finished:

- replace `dirs[id]` with a tombstone, for example a bit in a `Vec<u64>` bitset, so `dir_arrived` still knows that the parent was generated;
- keep a counter of outstanding needs, so the end-of-run "incomplete file data" check no longer scans the table.

Child generation (`dir.rs`, the `parent_plus1 != 0` branch) reads these from the parent:

- `dest` and `rel`;
- the child's own row: `entries[pidx]` (kind and name), `dir_created[pidx]`, `existing[pidx]` and `skipped[pidx]`.

The parent's generator can save that row per child directory in a small map until the child's DIR is generated. That removes the remaining reason to keep the whole parent, and with it every file row.

**~750 MB down to a window.**

**Done (44836a4b).** It was built as above, with two simplifications. A `RecvDir` is stored only if it needs files, and it is dropped when its last file arrives or fails. Each child's row is saved in `DirTable::children`, so no child counter is needed. The window turned out to be wider than hoped: a directory waits from its generate to its last file, and on a slow link that is most of the tree (§15).

### R3. Apply directory finals as subtrees finish (receiver, medium change)

With the child counter from R2, a directory's subtree is complete when its own needs and all its children's subtrees are done. Apply its mode and times then, as rsync does at the end of each segment, and drop the `FinalDir`.

The ordering guarantee stays the same: a directory's time is set after everything inside it. If R3 is postponed, at least store the destination-relative bytes and a 32-byte attribute record (mode, mtime, mtime_ns, uid, gid) instead of `PathBuf` + `Attrs`. That alone is ~150 MB → ~60 MB.

### A1. Slim `Attrs` (both sides, mechanical)

- `XattrSet` (32 B) and `AclSet` (56 B) sit inline in every `Attrs`, including every entry, even without `-X`/`-A`. Make them `Option<Box<..>>`, which is 8 B each.
- `atime` is `dead_code` on the send path.
- `hdev`/`ino`/`nlink`/`ctime`/`ctime_ns` are needed only with `PF_HLINK` or `--checksum` races. Move them into the same optional box.

`Attrs` then drops from 168 B to about 40 B. It helps everywhere entries live: `EntryMeta` on both sides, `FinalDir`, and the scan.

### A2. Allocator behaviour (both sides, measure first)

- glibc malloc on freya keeps per-thread arenas. With 8+ sender threads, freed listing memory may not return to the OS. `MALLOC_ARENA_MAX=2` is a free experiment. mimalloc is a larger one.
- The Mac's default zone allocator returns memory differently. Measure there with `footprint` or `vmmap --summary`, not only RSS.

A1 and A2 only pay off once S1 to R3 have removed tree-sized retention. Do them after.

## 7. Guarding against regressions

- Add the sender's `ru_maxrss` and the receiver's peak RSS to `--stats` output, or behind `--debug=mem`, so every benchmark records them without an external sampler.
- Add a test that sends a synthetic wide tree to a local receiver and checks that `VmHWM` stays under a bound that does not grow with entry count. Use, for example, 200k empty files in 50k directories, run twice at 2× the size; peak memory must not double.
- Keep the csearchv3 no-op run in the benchmark matrix. It is the most sensitive to listing retention and takes 17 s.

## 8. Suggested order

1. ~~**S1.**~~ Done; see §15.
2. ~~**R2 and R1.**~~ Done: the receiver on the Mac went from 1.4–1.5 GB to 290–333 MiB on csearchv3 (§15).
3. ~~**S3.**~~ Done (§16): the stand-in's receiver went from 113–158 MiB to about 40 on 400k-file copies. S2 can wait: with the window, few listings are alive at once.
4. **R3.** About 200 MiB of what remains on csearchv3 is one `FinalDir` for each of its 472k directories. The Mac's receiver stayed near 320 MiB with S3.
5. ~~**A2.**~~ Done (§17): two glibc arenas and reused DATA buffers took the sender's local csearchv3 peak from 241–249 MiB to 145–181, at the same speed.
6. **A1.**

Each step is measured on the csearchv3 initial and no-op runs. Wall time must not regress by more than run-to-run noise (±2 s on the initial copy, ±1 s on no-op).

# Part II: The Pi Zero 2 W over Wi-Fi

## 9. The target, and why it changes the priorities

| | Pi Zero 2 W | freya (sender) |
|---|---|---|
| CPU | 4× Cortex-A53 at 1 GHz, no ARMv8 crypto extensions | Ryzen 9 7950X, 16 cores |
| RAM | 512 MB, shared with the GPU and the OS | 64 GB |
| Network | 2.4 GHz 802.11n, single stream | 10 GbE (5 Gb/s on the current adapter) |
| Storage | microSD (or USB 2.0 through the one OTG port) | ZFS |

On the Mac, the link was idle at 21 MB/s, and the only scarce resource was the receiver's per-file cost. On the Pi, every resource is scarce at once.

- **Memory.** Part I measured about 800 B per entry on the receiver. Linux and sshd leave the Pi roughly 400 MB, so today's receiver fits about half a million entries before the OOM killer ends the run. csearchv3 would need 1.4 GB. The backup dataset surveyed in §11, with 2.81M files, would need about 2.2 GB. **A Pi cannot receive these trees at all today.** Bounded memory (Part I, S1–R3) is a precondition here, not an optimization.
- **Link.** A single-stream 2.4 GHz link usually carries a few megabytes per second of TCP, and the rate moves with signal, interference and the radio's power saving. At those rates every byte matters, and freya has CPU to spare to remove bytes. The trade-off reverses from the LAN, where xs-rs drops compression above 256 MiB/s.
- **CPU.** Every byte that arrives is decrypted by sshd, copied through a pipe, decoded, decompressed and checked by xs-rs, then written. The A53 has no AES instructions, so the ssh cipher matters: chacha20-poly1305, OpenSSH's default, is the cheap one. With four slow cores, sshd, the frame reader and the workers compete, and context switches and copies that are invisible on a 7950X take a real share of the budget.
- **Storage.** microSD cards are slow at small random writes and at metadata. ext4's journal turns every create into several small writes, and 512 MB cannot cache the inodes of a million-file tree, so a no-op run's `lstat`s go to the card.
- **Heat.** The Zero 2 W throttles under sustained load. CPU saved is sustained throughput gained.

Earlier evidence points the same way. On the Wi-Fi pair in `benchmarks/results/wifi/W1-baseline` (a Pi 4 and a desktop, October, the C++ xs), xs used **0.94 to 4.1× rsync's CPU** and **1.0 to 7.9× its RSS**, cell by cell. Its wall time was mostly no better than rsync's on fresh copies. A Pi Zero 2 W has a quarter of a Pi 4's memory and a slower CPU.

### What "maximize the transfer rate" means here

The rate that counts is **source bytes per second of wall time**. Its ceiling, for a given scenario, is the lowest of three limits:

1. the measured link rate (iperf3, Pi as the receiver, at the start of each block) × the compression ratio the sender achieved;
2. the card's write ceiling for that scenario's size mix: MB/s for large files, and creates per second for small ones, measured locally on the Pi;
3. the Pi's CPU ceiling: how fast sshd + xs-rs can take bytes off the link with all four cores, measured by sending from a RAM disk to `/dev/shm` on the Pi.

The epics in §12 report every result as **a fraction of that ceiling**, and as Pi CPU-seconds per GB and per 10k files. A change that raises the rate must say which ceiling it moved, or how much closer it came to it.

## 10. Where the Pi spends CPU today

The receive path, per byte:

| step | where | cost driver |
|---|---|---|
| decrypt and MAC | sshd | the cipher: chacha20-poly1305 (no AES on the A53) |
| pipe into xs-rs | kernel | one copy; pipe size (64 KiB by default) sets the wakeup rate |
| frame read and decode | reader thread | one more copy into the frame buffer |
| zstd decompress | worker | about constant per output byte, whatever level the sender chose; window size sets cache pressure and memory |
| XXH3-64 check of each DATA frame | worker (`receiver/data.rs`) | NEON-friendly, but a second pass over every byte |
| `write(2)` | worker | page cache, then the card |

Per file:

- **generate:** `lstat` against the destination, `mkdir` for new directories, the NEED.
- **write:** `openat` (creating new files under their final name since the direct-create change), `write`, `fchown`/`fchmod` only when needed, `futimens`, `close`.
- **directories:** times and modes are set at the end.

The receiver runs `DEFAULT_JOBS` = 4 workers, and the sender `DEFAULT_SENDER_JOBS` = 8.

What already helps the Pi:

- **Adaptive compression level** (`compression.rs`). The level comes from the measured writer rate: 1 above 64 MiB/s, 3 between, 6 below 8 MiB/s. It is capped by how fast this machine's workers compress (constants from the Pi 4 and Pi 5 compression study). On Wi-Fi that means level 6, which is far below what freya could afford.
- **Skip-compress list.** This is rsync's list. It lacks several container formats that dominate the surveyed bytes (§11): `cbz`, `cbr`, `epub`, `avif`, `rvz`, `chd`, `cia`, `pbp`.
- **Delta transfer** above 1 MiB (`DELTA_THRESHOLD`). The receiver reads the basis file and builds the signature, so the Pi pays card reads and hashing for every candidate.

## 11. Real-world scenarios from `/mnt/raid6`

### How they were sampled

`/mnt/raid6` is a 17 TB raidz2 pool, `tank`, with 14 datasets and about 33M inodes; `df -i` counts 28.7M of them in the root dataset alone. A time-boxed survey (`benchmarks/lab/survey.py`) walked each top-level area for 60 s at idle I/O priority, popping a random pending directory each time so that a truncated walk still samples across the tree. One flat area needed 120 s.

The survey records only aggregates:

- size quantiles and histogram;
- files per directory and depth;
- extensions by count and by bytes;
- hard links and symlinks;
- mtime age;
- zstd -3 ratio on the first MiB of up to 40 sampled files.

Folders of private adult content, the trash and the benchmark folders were skipped. No file or folder names appear here.

The survey reached 363k files and 51 TiB across 29 areas. The walks were truncated in the largest small-file areas, so their counts are samples, not totals. The root dataset's 28.7M inodes are mostly in areas the walk could only sample. A full inventory is part of PI-1.

### What the data holds

By bytes it is overwhelmingly **large, already compressed media**:

- **Video:** mkv, mp4 and m2ts make up more than 38 TiB of what was seen.
- **Compressed archives and disc images:** 7z, zst, rvz and chd make up about 7.4 TiB.

By file count, the small-file areas are backups, working trees, unpacked ebooks and a flat cache directory. On those, both memory and per-file cost bind.

| | scenario | from (kind of area) | sampled | size p50 / p90 | files per dir p50 / p90 | zstd -3 | what it stresses on the Pi |
|---|---|---|---|---|---|---|---|
| **W1** | Video library | movies, series, anime, documentaries, lectures, recordings | 39k files, 39 TiB | ~180 MB for films, series and anime / 0.6–33 GB | 2–13 / 3–48 | 1.0–1.5 | Link-bound streaming. Per-byte Pi CPU (sshd, copies, check, write) and sequential card writes. Resuming a multi-GB file after a Wi-Fi drop. 12–25% of the files are tiny sidecars (nfo, srt, jpg). The documentaries carry Blu-ray folder trees, with tiny mpls/clpi/bdmv files beside 10+ GB m2ts streams. |
| **W2** | Comic and ebook library | a reading-server library, comics, ebooks and audiobooks, a downloads folder | 117k files, 2.2 TiB | 2–12 MB / 26–46 MB | 1–99 / 29–3,057 | 1.0–1.1 | Compressed containers (cbz, cbr, epub, pdf, avif) that the skip-compress list misses: wasted compression attempts. Flat directories of up to ~3,000 files. Unpacked epubs (xhtml, png) as small files. One folder of 10.9k mostly **zero-length** placeholders, which is pure metadata. |
| **W3** | ROM and disc-image collection | ROM sets, an emulator-frontend tree, a disc-image set | 44k files, 7.6 TiB | 0.6–2 MB (283 MB for the disc set) / 33 MB–1 GB | 2–1,717 / 2–1,717 | 1.0–1.3 | GB-scale rvz, chd, 7z and zst (incompressible; rvz and chd are not on the list). Thousands of small raw cartridge ROMs (smc, gba, z64) that do compress. Flat folders of ~900–1,700 files with png/mp4 media. **87% of the frontend tree changed within 30 days**: an incremental case. |
| **W4** | Music library | music | 4.6k files, 78 GiB | 15.6 MB / 36 MB | 11 / 21 | 9.6 (see note) | Album directories of FLAC with cue, m3u and cover art: medium files with a per-file cost. Note: FLAC should not compress, but the probe reached 9.6×. That points to files that are mostly zeros (preallocated or incomplete), so sparse handling (`-S`) and zero-run detection matter. To be confirmed in PI-1. |
| **W5** | Photo collection | an image archive | 14.6k files, 8.4 GiB | 360 KB / 1.3 MB | 15 / 32 | 1.0 | Mid-size incompressible files, where per-file and per-byte costs are both visible. |
| **W6** | Backups and working trees | the backup dataset (2.81M files), dated backup folders, a temp tree (1.24M files), a build tree, a code-search index | 17k files, 1.0 TiB | 2.7–9.8 KB / 33 KB–27 MB | 0–5 / 1–298 | 1.0–18 | Millions of entries, which means **memory**. Per-file CPU and card metadata. json, xml and source that compress well. Nesting 7–8 deep, with directory chains that are nearly empty. Hard links and symlinks in the build tree. **Disk images in the same trees** (283 GiB of img, plus qcow2), which want delta. The build tree changed entirely within 30 days. |
| **W7** | Flat cache directory | one cache or object store | 123k files, 145 GiB | 3.2 KB / 175 KB | one directory of **102,089** | 1.06 | One huge listing: DIR frame size, per-directory state on the receiver, and the S3 window rule for a directory bigger than the window. An ext4 htree on the card. Small incompressible files that each cost a compression attempt. |
| **W8** | Time Machine sparsebundle | a Time Machine backup | 2.5k files, 622 GiB | 16 KB / 512 MiB | 1,244 | 1.2 | Incremental runs where only a few 512 MiB band files change. Delta on big files: the **Pi reads the basis** from the card. Sending a band whole at 4 MB/s takes about two minutes, while reading it from the card takes 10–30 s. So delta should win, but the cost lands on the weakest CPU. |

Each scenario runs in three shapes: **fresh** (empty destination), **no-op** (nothing changed) and **incremental** (the survey's mtime ages say what fraction changes: 0–1% for libraries, 12–87% for ROMs and the frontend tree, 100% for build trees). Each also runs in two directions: freya → Pi, and Pi → freya (§12, PI-9).

## 12. Epics

Each epic says what it is for, what work it contains, and when it is done. "Ceiling" and "fraction of ceiling" are defined in §9. Every result records:

- the Pi's user and system CPU for xs-rs and sshd;
- the Pi's peak RSS (`VmHWM`);
- the iperf3 rate and Wi-Fi signal (RSSI) at the start of the block;
- the throttle flags and temperature (`vcgencmd get_throttled`, `measure_temp`).

### PI-0 · Testbed and ceilings

**Goal:** a Pi Zero 2 W in the lab harness, with each scenario's three ceilings measured before any tuning.

Work:

- **Hardware and OS.** Raspberry Pi OS Lite 64-bit. A named A1/A2 microSD card, with its model recorded. A 2.5 A supply and a heatsink. Wi-Fi power saving recorded, and later a factor (PI-7).
- **Lab entries.** Add a host `zero` and a link `wifi-zero` to `benchmarks/lab/hosts.toml`. Install the static aarch64 xs-rs (`xs-rs --install zero`; the old `rs/backlog.md` notes this has only been checked against a fake aarch64 host).
- **Ceiling probes.** iperf3 in both directions. Card ceilings: sequential write MB/s, and creates per second for 4 KiB and 64 KiB files, run locally with fio or a small script. Pi CPU ceiling: freya → Pi into `/dev/shm`, with the card out of the path.
- **Baselines** for every scenario: `rsync -a`, `rsync -az`, `tar | zstd | ssh` (a streaming ceiling with no per-file protocol), and xs-rs at its defaults.

**Done when:** a report gives each scenario's three ceilings and each tool's fraction of ceiling, CPU-seconds per GB, CPU-seconds per 10k files and peak RSS on the Pi.

**Status (2026-12-07):** a Pi 5 stand-in is in the lab and the first ceilings and baselines are in §14. Still to do: the real board, the scenario corpora, and no-op and incremental runs.

### PI-1 · Scenario corpora from the survey

**Goal:** reproducible W1–W8 corpora that can be shared without private data.

Work:

- **Synthetic corpora.** Turn the §11 statistics into `benchmarks/lab/corpora.json` specs: size quantiles, files per directory, depth, extension mix, compressible fraction, zero-length fraction, plus one flat 100k directory. The lab's generators make content with the right compressibility; real media bytes are never copied.
- **Real subsets.** Each kept to 2–20 GB, so a Wi-Fi block fits in minutes. Their manifests stay on freya and out of the repo.
- **Full inventory.** Run the survey without a time limit, at night, to replace the truncated counts. Confirm W4's zero-filled files.

**Done when:** each scenario has a synthetic corpus pinned by digest, and a real subset with a local manifest.

### PI-2 · Fit in 512 MB

**Goal:** the Pi's xs-rs peak RSS stays under **64 MiB** at any tree size, as receiver and as sender.

Work:

- **Part I's changes.** R1, R2 and R3 on the receiver. S1, S2 and S3 for when the Pi sends. A1 on both.
- **Size buffers by link rate, not by constants.**
  - The outbox's `MAX_QUEUED` is 48 MiB, a tenth of the Pi's RAM. Make it about 2 s of the measured rate, between 1 and 48 MiB.
  - The receiver's 16 MiB `QUEUE_MAX`, the 256 KiB batches and the per-worker buffers should come from one memory budget.
- **Cap the zstd window the Pi must hold.** The receiver advertises a memory budget at handshake. The sender clamps `windowLog` so that decompression state × workers fits.
- **Thread stacks.** Worker threads should ask for small stacks rather than the 2 MiB default.

**Done when:** W6 (backup dataset size) and W7 complete on the Pi with peak RSS under 64 MiB. Peak RSS also stays flat between a 100k-entry and a 1M-entry synthetic tree.

**Status (2026-12-08):** S1, R1, R2 (§15), S3 (§16) and the sender's allocator (§17) are in. On the stand-in the receiver peaks at 13 MiB on a 400k-file no-op, 43–54 MiB on the small corpus, about 40 MiB on 100k–400k-file copies, and 49 and 76 MiB on a 1M-file copy. Next: size buffers by link rate, then R3. The allocator change is not yet measured on the stand-in.

### PI-3 · Spend freya's CPU to save Wi-Fi bytes

**Goal:** when the link is the ceiling, send fewer bytes, without adding Pi CPU per source byte.

Work:

- **Raise the adaptive ladder above 6.** Add levels 9, 12, 15 and 19. The existing capacity rule (a level pays while this machine compresses faster than the link carries the lower level's output) already decides correctly. It only lacks rungs and their measured speeds.
  - On a 4 MB/s link, freya's 8 sender workers can afford level 19 on small text files.
  - zstd decompression speed barely depends on the level, so the Pi's cost per source byte stays flat, apart from the window cap in PI-2.
- **Dictionaries for small files.** W6's small json, xml and source files compress far worse alone than in context. Train a zstd dictionary on freya from a sample of the listing's small files, send it once, and compress small-file batches with it. Measure the gain against today's 256 KiB batches, which already give some cross-file context.
- **Extend the skip-compress list** from §11: cbz, cbr, cb7, epub, avif, heic, heif, jxl, rvz, chd, cia, nsp, xci, pbp, wbfs.
- **Check the sample probe.** Unknown extensions are already probed before compressing. Measure what the probe costs on W7's 100k incompressible files.

**Done when:** on W6 and W2, bytes on the wire are at or below `rsync -az`. Pi CPU-seconds per source GB do not rise. W6's fraction of ceiling improves by the compression gain.

### PI-4 · Cheapen the Pi's per-byte path

**Goal:** the Pi's CPU ceiling is well above the link × ratio on W1 and W3, and its CPU per GB is at or below rsync's.

Work:

- **Profile first.** Run `perf record -g` on xs-rs and sshd on the Pi, streaming W1 into `/dev/shm`, and produce a cycles-per-byte breakdown by the steps in §10.
- **Fewer copies.**
  - Read the pipe in large chunks, and raise the pipe size with `F_SETPIPE_SZ`.
  - Decompress straight into the write buffer.
  - Write a whole small-file batch with one `pwritev` where the layout allows.
- **Fewer thread hops.** On four slow cores the reader → worker hand-off costs wakeups. Measure context switches per MB. Try a fast path where the reader thread decodes and writes small batches itself when the workers are idle.
- **The XXH3-64 frame check.** Measure its share. If it is material, look at a cheaper fold, or at checking only frames the sender marks as uncompressed. ssh's MAC already covers the wire, but not the decompressor.
- **The ssh cipher.** Confirm chacha20-poly1305 is chosen. Measure `aes128-gcm` for contrast. Record sshd's share of Pi CPU per GB.
- **An experiment, not a default:** a direct TCP transport on a trusted LAN, to measure how much of the Pi's budget sshd takes.

**Done when:** W1 runs at ≥ 95% of the link ceiling with the Pi's total CPU (xs-rs + sshd) at or below rsync's on the same run.

### PI-5 · Cheapen the Pi's per-file path

**Goal:** on W6, W7 and W2, Pi CPU-seconds per 10k files at or below rsync's, and creates per second near the card's ceiling.

Work:

- **Create directories as their files arrive** on slow-IOPS destinations. Creating every directory first costs about 40% more card writes and a third of the card's rate on a one-file-per-directory tree (§14). *Done in 7db41ced: 67% → 89% of the card ceiling. The remaining gap to tar is about 13% more write IOs.*
- **Choose the worker count from the machine.** The receiver's 4 workers were tuned on a Mac with 10 fast cores, and there -j8 was already worse than -j4. Sweep -j1 to -j4 on the Pi. Then size the default from the core count and measured write latency: add workers while files per second still rises.
- **Cheaper stats.** Use `statx` with only the fields the comparison needs. Read directories with `getdents64` into large buffers.
- **Sort `lstat` by inode number** for no-op and incremental runs. On ext4 the inode table is laid out by inode number, so stat order sets how many card reads a directory costs. Measure W6 no-op with and without.
- **Keep the direct-create path** (new files created under their final name). Confirm the per-directory write batching helps on ext4 as well as APFS.
- **No fsync by default.** Record the card's write cache and the mount's commit interval with every result.
- **Zero-length files** (the W2 placeholder folder) should cost one `openat` + `futimens` + `close`, and no data frame.

**Done when:** W6 fresh and no-op reach the fraction-of-ceiling targets set in PI-0, and the j-sweep's best setting is the default on the Pi.

### PI-6 · Delta on a weak receiver

**Goal:** use delta only when it pays, given that the Pi pays for it.

Work:

- **A cost model per candidate file.** Delta pays when the time to send the bytes it saves, at the measured link rate, exceeds the basis read time at the card's measured read rate plus the signature CPU time. Choose per file instead of the fixed 1 MiB threshold.
- **W8 (512 MiB bands, few changed)** is the test. Also the disk images in W6.
- **Measure signature cost on the A53.** Try a coarser block size for big files on slow receivers, so there are fewer strong hashes.
- **Never hash whole files on the Pi** unless `-c` is asked for. The quick check (size + mtime) remains the default.

**Done when:** W8 incremental beats both whole-file xs-rs and `rsync -a` on the Pi, and W1 (no delta wanted) is unchanged.

### PI-7 · Wi-Fi behaviour

**Goal:** throughput that tracks the link as it changes, and no rework after a drop.

Work:

- **Queue depth.** A fixed 48 MiB outbox on a 4 MB/s link is 12 s of queue. That delays the level controller's view of the link, and it delays cancellation and progress. PI-2's rate-scaled outbox fixes both. Measure the controller's level changes against iperf3 under a moving rate.
- **Power saving.** Run each scenario with the radio's power saving on and off (`iw dev wlan0 set power_save off`). Document the difference rather than change the system.
- **Drops.** Take the Wi-Fi down for 10 s during W1 and W6. Measure how long until resume and how many bytes are re-sent. They should be bounded by what was in flight, using the resume prefixes in `resume.rs`.
- **RTT jitter.** Wi-Fi RTT spikes should not empty the Pi's queues. NEEDs are per directory and asynchronous, so check with W6's deep trees.

**Done when:** a drop mid-file costs at most the in-flight window plus reconnect time, and power-save on and off are both documented with numbers.

### PI-8 · Sustained throughput and heat

**Goal:** the rate at 30 minutes is the rate at 1 minute.

Work:

- Run W1 and W6 for 30 minutes.
- Log temperature, clock and throttle flags each second.
- Report the rate in 1-minute windows.
- Compare xs-rs with rsync at matched work.

**Done when:** no throttling with the reference heatsink, or the CPU saved by PI-4 and PI-5 shown to remove it.

### PI-9 · The Pi as sender

**Goal:** backups from the Pi to freya are link-bound, not CPU- or memory-bound.

Work:

- **Memory.** Sender memory (S1–S3) is what fits the Pi's own tree in RAM.
- **Compression capacity.** The adaptive level must measure the A53's compression speed quickly. It starts at level 1 and should step to 3 or 6 only if four A53 cores keep up with the link. Check the controller on W6 from the Pi.
- **Sender jobs.** The sender's 8 jobs exceed the Pi's 4 cores. Measure 2 and 4.
- **Scanning.** Large `getdents64` buffers, and `statx` with only the fields needed.

**Done when:** W6 from the Pi runs at ≥ 90% of the link × ratio ceiling, with peak RSS under 64 MiB.

## 13. Order of work

1. **PI-0 and PI-1.** Without ceilings and corpora, no result can be judged.
2. **PI-2.** Until memory is bounded, W6 and the larger trees cannot run on the Pi at all. S1, R1, R2, S3 and the sender's allocator are done (§15–§17). Rate-sized buffers and R3 are next.
3. **PI-3.** The biggest lever on a slow link, and its CPU is spent on freya.
4. **PI-5, then PI-4.** The first breakdown (§14) puts the per-file path first: the card binds small files and the receiver's directory order wastes a third of it, while large files already reach 95% of the link.
5. **PI-7 and PI-6.**
6. **PI-8 and PI-9.**

## 14. PI-0 on a stand-in: first ceilings and baselines

Measured 2026-12-07. Raw records, the summary script and the directory-order test are in
[`benchmarks/results/zero/PI-0/`](benchmarks/results/zero/PI-0/).

### The stand-in

No Zero 2 W is on the bench yet, so neo plays one: a Pi 5 (4 GB) on NVMe, wired to freya.
The `zero` and `wifi` verbs of `xsbench-helper` (version 4) shape it, and
[`benchmarks/lab/README.md`](benchmarks/lab/README.md) explains them in "A Pi Zero 2 W
stand-in". The settings used here:

| | Zero 2 W | Stand-in |
|---|---|---|
| CPU | 4 × A53 at 1 GHz, no AES | 4 × A76 capped at 1.5 GHz; one spinning task per core at nice −4 leaves each other thread about 29% of a core (estimated as A53 at 1 GHz); sshd joins the cgroup; ssh forced to chacha20-poly1305 |
| Memory | 512 MB, about 400 MB usable | the cgroup that holds xs-rs or rsync and their sshd is capped at 400 MB, page cache included, with no swap |
| Card | A1/A2 microSD on a 25 MB/s bus | `io.max` on the NVMe: 23 MB/s read, 18 MB/s write, 2,000/600 IOPS |
| Link | 2.4 GHz 802.11n, one stream | eth0 shaped to 40 Mbit/s each way with 2 ± 1 ms each way. iperf3 measures 38 Mbit/s (4.75 MB/s), with an RTT of 4–6 ms and no retransmits |

Each choice is an estimate until a real Zero calibrates it.

- **CPU share.** The single-thread `zstd -b1 -T1` on `/usr/bin/perf` gives 32.6 MB/s compression and 104 MB/s decompression here. The same command on a real Zero sets `CORE_PCT`.
- **CPU seconds.** "Pi CPU" below is cgroup time on the 1.5 GHz A76, sshd included. For Zero-seconds, multiply by about 3.4.
- **Journal.** The ext4 journal is written outside the cgroup, so the card model throttles metadata less than a real card would.
- **Wi-Fi.** The radio's airtime, retries and power saving are absent (PI-7).

### Corpora

| Corpus | What | Size | zstd ratio |
|---|---|---|---|
| small | `csearchv3/congress/data/93`: 26,224 JSON files of about 5 KB, **each in its own directory** (26,232 directories) | 127 MB as tar | 8.5 at -1, 10.3 at -3, 14.3 at -9, 20.1 at -19 |
| large | three 64 MiB random files, standing in for video (W1) | 201 MB | 1.0 |

These are stand-ins until PI-1's scenario corpora exist. The small corpus is the worst case
for directory cost, not a typical tree.

### Ceilings

Each is the best of three runs, with data flushed to the card inside the timing.

| | small | large |
|---|---|---|
| Link × ratio (4.75 MB/s × zstd -3 ratio) | 49 MB/s → 2.6 s | 4.75 MB/s → 42.4 s |
| Card: `tar \| tar` from tmpfs on the Pi itself | 88.8 s (1.4 MB/s, 295 files/s) | 12.6 s (16.0 MB/s) |
| Pi CPU: unshaped link, card limits off | 13.2 s (tar \| zstd \| ssh) | 5.2 s (xs-rs, rsync -az) |
| **Binding ceiling** | **card, 88.8 s** | **link, 42.4 s** |

The card binds small files, and the link binds large ones. CPU binds neither: with four
slow cores, the Pi has about 7× headroom on small files and 8× on large.

### Fresh copies over the shaped link

Median of 3, settled time (the copy, then `sync` of the destination). RSS is the largest
process in the receiving tree (`rusage-wrap`).

| small | settled s | % of ceiling | Pi CPU s (per 10k files) | write IOs | tree RSS MiB | freya CPU s |
|---|---|---|---|---|---|---|
| tar \| zstd -3 \| ssh | 86.7 | 102% | 3.4 (1.3) | 47.8k | 7 | 2.4 |
| xs-rs (auto compression) | 132.4 | 67% | 6.3 (2.4) | 72.5k | 80 | 2.8 |
| xs-rs -z | 128.9 | 69% | 6.1 (2.3) | 71.4k | 70 | 3.3 |
| rsync -a | 132.3 | 67% | 6.2 (2.4) | 72.9k | 38 | 3.7 |
| rsync -az | 126.7 | 70% | 5.2 (2.0) | 67.4k | 42 | 3.4 |

| large | settled s | % of ceiling | Pi CPU s (per GB) | tree RSS MiB | freya CPU s |
|---|---|---|---|---|---|
| tar \| zstd -3 \| ssh | 44.3 | 96% | 2.7 (14) | 7 | 1.0 |
| xs-rs | 44.5 | 95% | 2.5 (12) | 7 | 0.4 |
| xs-rs -z | 44.6 | 95% | 2.4 (12) | 7 | 0.4 |
| rsync -a | 44.6 | 95% | 2.5 (12) | 7 | 0.8 |
| rsync -az | 44.7 | 95% | 2.4 (12) | 7 | 1.2 |

With the link unshaped (the CPU condition), xs-rs's tree peaked at 69 MiB on small and
71–102 MiB on large. Its queues fill when the link is fast. rsync's stayed at 37–42 MiB
and 7 MiB.

### What it says

1. **Large files are done.** Every tool reaches 95% of the link. The Pi spends about 12
   A76-seconds per GB, about 40 Zero-seconds. At 4.5 MB/s that is about a fifth of one
   Zero core, nearly all of it sshd's chacha20 and the copy. PI-4 matters only when the link is faster than
   the Pi's per-byte path, and with a 38 Mbit/s link it is not.
2. **Small files are bound by the card, and xs-rs loses a third of it to its own write
   order.** xs-rs and rsync both reach 67–70% of the card ceiling, and tar reaches 100%.
   The time gap tracks the write IOs: about 25k more than tar, at about 550 IOPS, is
   about 45 s, which is the whole difference. A local test on neo found the cause
   (`directory-order.txt`). tar copying the same tree issues 42–49k write IOs. Run with
   every directory created first, then the files, it issues 67.8k (313 MB written instead
   of 231 MB) and takes 118 s instead of 94 s. That is the count xs-rs and rsync reach:
   both create directories ahead of their files. A directory block that is written back
   empty is written again when its file arrives. Block placement may also suffer when
   all the directories are allocated in one burst. Either way, on a card the order
   costs about 40% more writes. The receiver's "directories first, times at the end"
   change from the LAN work helps APFS on an SSD and hurts here.
3. **Memory is over budget even on 26k files.** xs-rs's process tree peaks at 70–80 MiB,
   and at up to 102 MiB with a fast link. rsync stays at 37–42 MiB. The target is 64 MiB
   for any tree (PI-2). Bounding the queues by link rate (PI-2) is the cheap part. Per-
   entry memory (Part I) is the rest.
4. **Compression does not matter for small files on this link.** The ratio is 10:1, the link
   ceiling is 2.6 s and the card's is 89 s. PI-3 pays only on compressible data large
   enough that the link binds: W6's disk images and backups. That needs PI-1's corpora.
5. **CPU on the Pi is not the constraint yet.** On small files xs-rs spends 2.4 A76-seconds
   per 10k files, about the same as rsync and twice tar. That is about 8 Zero-seconds
   per 10k files, spread over four cores. It will matter on no-op and incremental runs,
   where the card does no writing (next step).

### Changes this makes to the epics

- **PI-5 gains a first item: create a directory when its first file is ready, or write a
  directory's files in the same pass that creates it.** This is for slow-IOPS
  destinations. Measure on the stand-in with the small corpus: the target is tar's write-IO
  count and ≥ 95% of the card ceiling. Keep directories-first where it helps (APFS),
  chosen by measurement, not by platform name.
- **PI-2 is confirmed as the second priority.** The 64 MiB target is already broken at 26k
  files.
- **PI-0 remaining:** the real Zero (calibrate `CORE_PCT`, the card model and the link),
  PI-1's scenario corpora, and no-op and incremental runs, where the per-file stat path,
  not the card, should bind.

### Follow-up: directories made with their own listing (7db41ced)

The receiver now makes a new subdirectory in its own `generate`, just before it asks for
that directory's files, rather than in its parent's, with all of its siblings. A directory
that gets no DIR frame of its own (a mount point under -x, a directory without -r) is
still made at once. The sender sends a frame even for a directory it cannot read, and the
unreadable-source test checks this, including from a C++ sender.

| | Before | After | tar |
|---|---|---|---|
| Local copy on the stand-in, 3 runs (`lazy-mkdir-local.txt`) | 125.5–135.4 s, 73–75k write IOs | 100.2–101.6 s, 50–57k | 90.9–93.0 s, 47–51k |
| Over the shaped link, median of 3 (`lazy-mkdir-wifi.jsonl`) | 132.4 s (67% of the card ceiling), 72.5k | 99.3 s (89%), 52.1k | 86.7 s, 45.9k |
| csearchv3 to the Mac at -j4, 4 rounds (`lazy-mkdir-mac.txt`) | 118.3–137.1 s, median 129.9 | 131.6–138.5 s, median 133.6 | — |

On the Pi model this is 25% faster, and the write count is within 13% of tar's. On the Mac
the paired differences run from +14.8 s to −0.6 s, while the old receiver alone drifted
from 118 to 137 s across rounds. So any cost on APFS is a few percent at most, inside the
noise. One thing is consistent there and not explained: freya's system CPU is 1–8 s
higher with the new order. The new order is the default on every platform. The rest of
the gap to tar (52k against 46k IOs, and 99 s against 87 s) is the next per-file item for
PI-5.

## 15. PI-2, first step: S1, R1 and R2

Measured 2026-12-08. Raw records and the scripts that drew them are in
[`benchmarks/results/zero/PI-2/`](benchmarks/results/zero/PI-2/).

### What changed

- **S1 (ebee591e).** A sender entry holds its source path once, not three times.
- **R2 (44836a4b).** A parent's generator saves a small row for each subdirectory, so
  nothing else needs the parent. A bitset records which directories have been generated.
  A `RecvDir` is kept only while files it needs are still to come.
- **R1 (5c52dc38, then ae2cca2c).** After a DIR frame, the reader waits while more than
  32k listed entries wait to be compared, but only if no directory is waiting for files.
- **A hang, and its test (ab487a04).** As first written, R2 still asked the table, not the
  bitset, whether a child's parent had been generated. A child whose parent was already
  released then waited for it forever: 3 hangs in 3,200 runs of the devices test, and 99
  in 100 on a tree of short chains. The new test in `workers.rs` copies that tree five
  times, and fails within 30 s if the hang returns.

Tests, clippy and difftest are unchanged: the same 43 difftest cases fail as before, all
for reasons that predate this work.

### The receiver's peak RSS

| | Before (7db41ced) | After (ae2cca2c) |
|---|---|---|
| Stand-in, small corpus over the shaped link | 61.5–69.6 MiB (4 runs) | **47.7, 48.5** |
| Stand-in, 400k-file copy, card limits off | 181–197, median 183 (3) | 150–212, median 160 (6) |
| Stand-in, 400k-file no-op | 158 (1) | **13.0** |
| freya, local 400k-file copy (-j4) | 182–197 (4) | 109, 129 |
| freya, local 400k-file no-op (-j4) | 137–154 (4) | 5, 8 |
| Mac, csearchv3 initial copy (-az -j4) | 1,396, 1,497 | **290, 333** |
| Mac, csearchv3 no-op | 1,180–1,393 (4) | 189–248 (7) |

The 400k-file tree is synthetic: 4,000 directories of 100 files of about 100 B. On the
stand-in, "RSS" is the largest process in the receiving tree. On the Mac it is sampled
`ps` RSS every second.

Speed is unchanged. On the stand-in the small corpus settled in 90.8 and 95.0 s, against
80.7–96.8 s before. On the Mac, copies took about 132 and 135 s against 130 and 143 s.
csearchv3 no-ops took 26.4–27.9 s against 25.2–26.4 s, but nine more no-ops with the R1
window at 32k, 128k and unbounded spread over 19.8–29.7 s whatever the window. A 2 s
difference is inside that noise.

The sender changed less. On the Mac runs, freya's peak was 337–374 MiB against 348–358 for
the copy, and 128–218 against 132–257 for the no-op (one no-op reached 664). S1 removed
two path copies per entry. The sender's peak is still set by how far its walk runs ahead
(S3), as §5 found.

### R1 held the reader too often at first

As first built, R1 held the reader whenever 32k listed entries waited. On the stand-in's
400k-file copies that raised the peak (in MiB, 400k-file copies on the stand-in):

| R1 | copy, median (runs) | no-op (runs) |
|---|---|---|
| none | 160 (9) | 90–104 (4) |
| hold whenever 32k entries wait | 213 (9) | 13.0–13.5 (6) |
| hold only while no files are owed (kept) | 160 (6) | 13.0 (1) |

The reader carries DATA as well as listings. Holding it holds the data that the generated
directories are waiting for, and each such directory's state (its entries, the destination's
stat of each, its need set and an open handle) outweighs its parsed listing. With nothing owed, as in a no-op or an update of a few files, the
backlog is all comparing. Workers clear that without reading on, so holding the reader
then is both safe and worth it. When files are owed, R1 now lets the reader run.

### What still grows

- **Directories listed ahead of their data.** A directory's state lives from its
  generate until its last file arrives. When the link or the card is slower than
  comparing, that span covers most of the tree: about 400 B per file, 150 MiB at 400k
  files on the stand-in. The receiver cannot bound this alone. Holding the reader to
  bound it would hold the very data that frees it. The sender can: S3's window, counted
  as entries listed whose files are not yet sent, bounds the sender and receiver together.
- **Directory finals.** Every directory keeps a `FinalDir` until the end (R3). On csearchv3,
  with 472k directories, that is most of the 190–250 MiB left on the no-op.

Against PI-2's 64 MiB: the small corpus (48 MiB) and any no-op of a tree with few
directories now fit. Copies of large trees do not. S3 comes next, then R3.

## 16. PI-2, second step: S3, and what the sender holds besides listings

Measured 2026-12-08. Raw records are in
[`benchmarks/results/zero/PI-2/s3/`](benchmarks/results/zero/PI-2/s3/).

### What changed

- **S3 (412e6d6c).** The walk lists no further while the listings sent and not yet finished
  hold 32k entries. A listing is finished once its NEED is back and every file it asked for
  has been read, which is when both ends free it. With nothing listed, one listing goes out
  whatever its size. The gate is in the workers' choice of job, so a worker that may not walk
  reads instead, and `-j1` cannot wait on itself. A new test copies a tree with one directory
  larger than the window, and the whole suite and difftest also pass with the window at 16
  entries. 300 copies of the short-chains tree and 16 wide100k copy/no-op pairs with that
  16-entry window did not hang.
- **Range readers bounded (72c24b92).** A lone large file under an explicit `-jN` is read in
  4 MiB ranges by several threads. They handed ranges over an unbounded channel, so a whole
  file could wait in memory. Now each reader holds at most two.
- **The outbox bound made real (a8aea179).** The writer zeroed the queue's byte count when it
  took the queued frames, before writing them, so 96 MiB could be held, not 48. Frames now
  count until written.

Tests: 182 pass. Clippy is clean. Difftest is unchanged at 185/43.

### The receiver

| Peak RSS, MiB | Before S3 (r1h) | S3 |
|---|---|---|
| Stand-in, wide400k copy (card limits off) | 113, 149, 158 | **39, 42, 43** |
| Stand-in, wide100k copy | 72 | 32 |
| Stand-in, wide1m copy | — (would not fit the cgroup's 400 MB before R2) | 49, 76 |
| Stand-in, wide400k no-op | 13.0, 13.5 | 13.0, 13.5 |
| Stand-in, small corpus over the shaped link | 50, 50, 51 | 43, 46, 54 |
| freya, local wide400k copy, -j4 (receiver) | 66, 119 | 33, 39 |
| Mac, csearchv3 copy (`-az -j4`) | 396, 407 | 312–327 (4 runs) |
| Mac, csearchv3 no-op | 196, 247 | 235, 235 |

On the stand-in, S3 is what PI-2 needed: copies of synthetic trees came down from 113–158
MiB to about 40, and the window now bounds what the receiver holds for files still to come.

Two things remain:

- **The Mac's receiver stayed near 320 MiB.** csearchv3 has 472k directories, and every one
  keeps a `FinalDir` until the end (R3). The receiver's RSS climbs steadily through the copy and
  peaks at the end, as it did before. The window cannot bound that.
- **The 1M-file tree peaked at 49 and 76 MiB.** That is short of doubling from 400k files (and 100k to
  400k went 32 → 41), so there is no per-file state left. But one run is over the 64 MiB target,
  and the spread between two identical runs points at the allocator, as on the sender below.
  PI-2's "flat from 100k to 1M" is close, not met.

### The sender

| Peak RSS, MiB | Before S3 (r1h) | S3 |
|---|---|---|
| freya, local wide400k copy, -j4 | 71, 110 | 27, 27 |
| freya, local wide400k copy, -j1 | 79, 33 | 21, 20 |
| freya to the Mac, csearchv3 no-op | 180, 440 | 102, 107 |
| freya to the Mac, csearchv3 copy | 356, 431 | 344–394 (4 runs); 305, 332 with the range fix |
| The stand-in sending (a pull of wide400k) | 13.4–13.6 | 13.0–13.6 |

The no-op and the synthetic copies show the window working. The csearchv3 copy did not move,
and its time series says why: the sender sits at about 100 MiB for most of the run and jumps
to 300–400 near the end. That is where the tree's 30–113 MiB zip files are. Reproduced
locally (csearchv3 to freya's NVMe over `fakessh`):

| Sender, local csearchv3 copy | Peak RSS | Wall |
|---|---|---|
| s3b, default jobs | 260–265 MiB | 66–77 s |
| s3c (outbox fixed) | 239–247 MiB | 66–75 s |
| s3c with `MALLOC_MMAP_THRESHOLD_=262144` | **129–139 MiB** | 78 s |

The range fix and the outbox fix removed real excess, but most of the spike is glibc. After
the first large buffer is freed, glibc raises its mmap threshold, so later 1 MiB DATA buffers
come from per-thread arenas. Those fragment, and the arenas do not shrink. Pinning the threshold
halves the peak, but costs about 11% of wall time on a fast local copy (both ends mapped and
unmapped every buffer). The better fix is to stop churning: reuse DATA buffers through a small
pool, so neither the arenas nor mmap see them (backlog-optimize M5).

### Speed

Unchanged within noise:

- **Stand-in wide400k copies.** 31.8–37.1 s with S3, against 29.3–36.5 s.
- **The small corpus over the shaped link.** S3 settled in 67.4, 87.6 and 95.5 s, against
  86.9–93.3 s.
- **Mac csearchv3 copies.** 124 and 135 s against 121 and 124 s in one set, and 147–156 s for
  every build in a later set. The Mac was slower for all of them that hour.
- **Mac no-ops.** 19.2 and 24.1 s against 19.7 and 28.2 s.

A window of 32k entries did not slow a no-op on the LAN. Whether it limits a no-op at 20 ms of
RTT is still to be measured (backlog-optimize L2).

### Where PI-2 stands

- **The receiver on the stand-in.** 40–50 MiB for 100k–1M-file copies, with one run at 76 MiB.
  The 13 MiB no-op and the 43–54 MiB small corpus fit too.
- **The sender.** About 100 MiB on a large real tree between spikes. Most of that is the 48 MiB
  outbox and per-worker buffers. The rest is allocator retention.
- **Next.**
  1. Reuse DATA buffers, for the allocator (M5).
  2. Size the outbox and queues by link rate (M6). 48 MiB is a tenth of the Pi's RAM.
  3. R3, for trees with many directories.

## 17. PI-2, third step: the sender's allocator (M5)

Done in ee501220. §16 found that the sender's csearchv3 peak is set by glibc, not by what the
sender holds: about 70 MiB was live at the peak against 210–245 MiB resident.

### What changed

- **Two malloc arenas.** At startup, on Linux with glibc, xs-rs calls `mallopt(M_ARENA_MAX, 2)`
  unless `MALLOC_ARENA_MAX` is already set. By default glibc gives each thread its own arena,
  up to eight per core, and memory freed in one arena serves only that arena. DATA buffers are
  built by workers and freed by the writer thread, so they strand memory across arenas.
- **Reused buffers.** A small pool (`buffers.rs`, at most 32 MiB held) takes back written
  payloads, file-read buffers and compression scratch.
- **Frames at their size.** Compression goes into a reused buffer and is sent as a copy at its
  own size. A small block (an idle worker's flush) is sent as a copy and the worker keeps its
  buffer. The outbox counts frames by capacity, which is what they hold.
- **One zstd context per thread**, instead of one created and freed for every frame.

### Results

Local csearchv3 copy, sender peak and wall time (`benchmarks/results/zero/PI-2/m5/local/`):

| Sender | Peak RSS, MiB | Wall, s |
|---|---|---|
| s3c (§16), glibc as it is | 239–249 (7 runs) | 66–75 |
| m5 pool alone, glibc as it is | 199–250 (8 runs) | 64–80 |
| m5 with `malloc_trim(0)` every second | 220 | 66 |
| m5 with `MALLOC_MMAP_THRESHOLD_=262144` | 120 | 81 |
| m5 with mimalloc | 231–308 | 74–82 |
| m5 with `MALLOC_ARENA_MAX=1` | 148, 161 | 70, 77 |
| m5 with `MALLOC_ARENA_MAX=4` | 161, 211 | 64, 80 |
| m5 with `MALLOC_ARENA_MAX=2` | 153–184 (5 runs) | 66–76 |
| **ee501220 (two arenas built in)** | **145, 162, 181** | **74, 64, 73** |

Against s3c in the same alternating set (241, 243, 249 MiB; 68, 71, 72 s), the peak falls by
a third and wall time does not move. Run-to-run spread on this machine is ±6 s.

- **The pool alone did nothing measurable.** The arena limit is what moved the peak. The pool
  stays: it did no harm, and with two arenas shared by every thread it keeps most large
  allocations off their locks. That is not measured on its own.
- **mimalloc** held more and ran slower. **A pinned mmap threshold** held least but cost
  every buffer a map and an unmap, 15–25% of wall time. **`malloc_trim`** returns only the
  top of each heap, which fragmentation keeps in use.

### Not measured

- **The stand-in.** The 1M-file receiver peaked at 49 and 76 MiB with S3, and the spread looks
  like the same arena effect. The receiver runs the same `mallopt`, so it should narrow. The
  script is in `benchmarks/results/zero/PI-2/m5/pi.sh`; it has not run, because neo was
  unreachable after a network change.
- **The Mac.** macOS has no glibc, so only the pool and the frame changes apply there.

### Next

1. Size the outbox and queues by link rate (M6). 48 MiB is a tenth of the Pi's RAM, and is now
   most of the sender's live memory.
2. R3, for trees with many directories.
3. The stand-in's 1M-file copy, three runs, with this build.
