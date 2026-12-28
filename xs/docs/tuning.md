# Tuning xs

xs is meant to be fast with no options beyond the ones you would give rsync. This page says what it
chooses by itself, which options change that, and what to add for a hard drive, an NVMe drive, a
Wi-Fi link and the other common cases.

Written 2026-12-21 against the source tree. Every recommendation is marked **measured** (a lab
result exists, listed [at the end](#where-the-numbers-come-from)) or **expected** (it follows from
how the engine schedules work, and nobody has timed it yet). When a setting matters to you, spend
five minutes on [measuring it yourself](#measure-your-own-pair).

## The short version

| Copying… | Use | Why | Basis |
|---|---|---|---|
| to or from an NVMe or SATA SSD | `xs -a src/ dst/` | The defaults are sized for flash | measured |
| large files to or from one hard drive | `xs -a -j1 -W src/ dst/` | One file at a time, in order, with no second read of the old copy | expected |
| small files to or from one hard drive | `xs -a -j2 src/ dst/`, and compare with the default | Few heads to share, but reading still gains from a second worker | expected |
| to a USB stick or SD card | `xs -a -j1 src/ dst/` | One sequential writer; xs already flushes as it writes | expected |
| over 10 GbE | `xs -a --direct src/ host:dst/` | File data leaves ssh's single stream | expected |
| over 1 GbE | `xs -a src/ host:dst/`; add `-z` when pulling | Already at line rate; compression is free there | measured |
| over Wi-Fi or the internet | `xs -azP --timeout=60 src/ host:dst/` | Fewer bytes, and a dropped link resumes | measured for `-z` |
| the same tree again and again | add `--dest-index`, or `--watch` | Unchanged directories are not read again | by design, not timed here |

`-j` is the one option that matters for disks, and `-z` the one that matters for links.

## What xs chooses by itself

| | Default | Changed by |
|---|---|---|
| Sending workers (walk the tree, read files) | 8 | `-jN` |
| Receiving workers (compare listings, write small files) | 4 | `-jN` |
| Writers for large files | 1 | `-jN` with N above 1 |
| Splitting one large file into ranges | off | `-jN` with N above 1: a lone file of 32 MiB or more is read and written in 4 MiB ranges |
| `--direct` data connections | 3 | `-jN` (at most 16) |
| Compression, pushing | on while the link carries less than 256 MiB/s, at zstd level 1 to 3 | `-z`, `--no-auto-compress` |
| Compression, pulling or local | off | `-z` |
| Compression level with `-z` | 1 at 64 MiB/s and above, 3 between 8 and 64, 6 below 8, and lower whenever this machine cannot compress that fast | `--compress-level=N` |
| Data that will not compress | sent as it is: rsync's suffix list and more formats, plus a sample of each block | `--skip-compress=LIST` |
| Delta transfer | for a file over 1 MiB that the destination already has | `-W` turns it off |
| ssh cipher | OpenSSH's own; AES-128-GCM from the second transfer on when both hosts have AES hardware | `-e 'ssh -c CIPHER'` |
| Flushing to the device | left to the kernel; on a removable disk, as the data arrives | `--fsync` |
| Idle timeout | none | `--timeout=SECONDS` |

`-jN` goes to both ends: the remote side uses the same number. There is no separate setting for
each end yet.

## Disks

To see what a path is on, run `lsblk -d -o NAME,ROTA,TRAN,MODEL`: `ROTA` 1 is a hard drive. On
macOS, `diskutil info /Volumes/NAME` says "Solid State: Yes" or "No".

### NVMe and SATA SSDs

Use the defaults. Flash serves many requests at once, so eight readers and four writers are a
gain: on small files eight readers were three to four times as fast as one on both Raspberry Pis.
More than that has not paid in the lab: 16 workers were within the noise of the default on a USB
SSD (0.91× and 1.09× over two blocks), and 16 workers, 8 streams and larger blocks were all 2 to
5% slower than the defaults at 10 GbE.

- **One very large file on a fast link.** Give `-j4` or `-j8`. The file is then read, hashed and
  written in parallel ranges, which helps when one core's checksums are the limit. Expected; the
  default sends a lone file on one worker.
- **A copy within one filesystem.** xs always moves the bytes. It does not make reflinks or clones
  yet (OPT-B1 in the [backlog](../backlog.md)), so on btrfs, XFS or APFS `cp --reflink=auto` is
  instant where xs is not.
- **`--fsync`** flushes every file before it counts as done. Use it when the copy must survive a
  power cut the moment xs exits, and expect small files to take several times as long.

### One hard drive

A hard drive does one thing at a time, and moving the heads between files costs about 10 ms. The
defaults read eight files at once and write several, which is right for flash and wrong for a
spindle: files being written side by side end up interleaved on the platter, and reading them
back later seeks.

```bash
xs -a -j1 -W src/ /mnt/disk/dst/
```

- **`-j1`** is the one stream: one reader, one writer, one data connection, each file finished
  before the next begins.
- **`-W`** sends whole files. Without it, a changed file over 1 MiB is updated by delta: the
  receiver reads the old copy to describe it, then reads it again while writing the new one beside
  it, all on the same heads. Over a LAN the disk is slower than the link, so sending the file
  whole wins. Leave delta on (no `-W`) when the link is the slow part, as over Wi-Fi.
- **`--preallocate`** reserves each large file's space before writing it, which keeps it in one
  piece when you cannot use `-j1`.
- **Small files.** Writes go through the page cache and the kernel orders them, so the receiver
  suffers less than the sender. If the source is on flash and only the destination is a hard
  drive, compare `-j2` and the default before settling on `-j1`.
- **Reading from a hard drive.** The same rule holds for a cold source: `-j1` or `-j2`. Once the
  tree is in the page cache (a second run, a no-op check) the default is faster again.
- **USB hard drives** count as removable: xs writes each range out as it arrives, so the progress
  bar follows the disk and the copy is on it when xs exits. Nothing to set.

None of this has been timed with the Rust engine. The one hard-drive study (October, the C++
engine, small files from a Mac to an internal drive) found the plain defaults 1.35× faster than a
hand-tuned set of options.

### Several hard drives: RAID, ZFS, a NAS

More spindles take more requests, but a stripe still seeks. Start from `-j2` to `-j4` on a cold
pool, and the default on a warm one. On ZFS with a large ARC the second run of anything is served
from memory and the default is right. Expected; an earlier study found that a warm cache can
reverse which worker count wins, so measure cold and warm separately.

For a tree on ZFS that you copy repeatedly, `--journal` asks `zfs diff` what changed instead of
walking it.

### USB sticks and SD cards

xs detects a removable destination and flushes as it writes, so the end of the copy means the
data is on the card. Cards are slow at scattered writes, so `-j1` is the setting to try
(expected). On the lab's card limits the binding cost for small files was the card's write
operations, not the link or the CPU, and xs reached 67% of what one `tar` stream did before the
receiver was changed to make each directory together with its files (about 25% faster since).

### A network mount (NFS, SMB) as source or destination

Every `stat`, `open` and `rename` is a round trip, so here more workers help: try `-j16` for
small files. Add `-W`, because reading the old copy for a delta costs as much as sending the file.
Where you can, run xs on the server and use `host:path` instead of the mount. Expected.

## Links

### 10 GbE

ssh carries everything on one stream and encrypts it on one core. That is the ceiling: 365 to
374 MB/s pushing and 396 to 693 MB/s pulling between a Mac and a Linux host on a direct cable.

- **`--direct`** keeps ssh for login and control and sends file data on three sealed TCP
  connections of its own, each on its own core. `-jN` sets the number, up to 16. The server
  listens on the address ssh reached it at, so that port must be reachable (`--direct-port=N`
  fixes it for a firewall); if the connections fail, the data stays on ssh. To make it the rule
  for a host, set `direct = true` under `[host.xs]` in hosts.toml. At 1 GbE it ran at line rate
  like ssh; there is no 10 GbE figure for it yet.
- **Cipher.** xs asks for AES-128-GCM once it knows both hosts have AES hardware. In the lab that
  cipher was 1.4 to 1.7× faster end to end than ChaCha20 at 10 GbE.
- **Compression.** Leave `-z` off for media and archives. Automatic compression stops by itself
  above 256 MiB/s. For text and source code `-z` still pays: a large text tree crossed at
  6.7 Gb/s.
- **`xsh:PEER:path`**, where the two machines are paired with xsh, uses parallel data lanes
  without ssh. The lane count adapts; `--lanes=N` fixes it.

### 1 GbE

Use the defaults. xs fills 87 to 93% of the link on large and mixed trees. Compression costs
nothing here even on data that will not compress (a time ratio of 0.999 over eight blocks) and
doubled the speed of text (2.03×). A push compresses by itself; **add `-z` when pulling**, because
the far side compresses only when asked.

### Wi-Fi and the internet

The link is the slow part for large files, so every byte saved is time saved.

```bash
xs -azP --timeout=60 src/ host:dst/
```

- **`-z`**: the level follows the measured rate, up to 6 below 8 MiB/s, and drops when this
  machine cannot compress fast enough. Do not fix the level on a slow sender: a Raspberry Pi
  sending text at a fixed level 3 took 5.7 times as long as with the adaptive level.
- **`-P`** (`--partial --progress`): a file cut off by a dropped link is kept, and the next run
  checks what arrived and sends only the rest. Without it that holds for files of 64 MiB or more.
- **`--timeout=60`**: without it a link that dies silently leaves xs waiting.
- **Keep delta on** (no `-W`): a changed large file costs only its changed blocks.
- **`--bwlimit=RATE`** (KiB/s, or `2m`, `500k`) leaves room for everything else on the network.
  `--bwlimit=08-18:5M,0` does so by day only, and a copy that runs past 18:00 speeds up then. Give
  as many times as you like, as `22:30-06:00:0`; the first that fits counts, and a rate without
  times at the end is for the rest of the day.
- **`--tui`** lets you change the rate, or hold the copy, while it runs: see
  [commands.md](commands.md#watch-a-long-copy).
- **`--nice`** gives way to other programs, at the processors and the disks of both ends. An idle
  computer copies as fast as without it. On Linux the disks heed it only under the BFQ scheduler
  (`cat /sys/block/*/queue/scheduler`).
- **More workers do not help.** The radio is the limit, and each worker costs memory at the far
  end.
- For many short runs to one host, ssh's connection sharing (`ControlMaster auto` and
  `ControlPersist` in `~/.ssh/config`) saves the login each time.

On a shaped 38 Mbit/s link to a Raspberry Pi, large files ran at 95% of the link with or without
`-z`, and small files were held back by the Pi's card, not the link.

### Small machines

- **A Pi without AES instructions** (Pi 4, Zero 2 W): leave ssh's cipher alone. OpenSSH's default
  ChaCha20 is 4.6 times cheaper there than AES-GCM, and xs only asks for AES when both ends have
  the hardware.
- **Memory.** Neither end holds the whole tree: a 400,000-file copy peaks at about 40 MiB on the
  Pi stand-in. A lower `-j` holds fewer blocks in flight.
- **Let the big machine compress.** Pushing from a workstation to a Pi is better than pulling
  from the Pi with `-z` when the data is compressible: the sender does the work. Expected.

## The same tree, again and again

A run that finds nothing to do still lists the source and stats the destination. Three options
cut that:

| Option | What it does | Needs |
|---|---|---|
| `--dest-index` | Remembers what the destination held after the last clean run; a directory whose identity has not changed is not read again | Nothing else writing into the destination |
| `--journal` | Asks the filesystem what changed since the last run | A source on ZFS |
| `--watch` | Stays running and copies each change as it happens | Linux (inotify) and macOS (FSEvents); elsewhere, and on a network drive on macOS, it checks everything every 60 s |

Things that make every run slower and are worth leaving out unless you need them: `-c` (both ends
read every file), `-H`, `-A` and `-X` on trees that have none of them, and `--fsync`.

## Measure your own pair

```bash
# Before each cold run: flush, and empty the page cache (Linux, as root).
sync; echo 3 > /proc/sys/vm/drop_caches

# Time the copy and the flush together: a copy is done when it is on the disk.
time sh -c 'xs -a -j1 -W src/ /mnt/disk/try1/ && sync -f /mnt/disk/try1'
```

- Use a new destination directory for each run, and a tree like your real one.
- Run each setting at least three times, alternating them, and compare medians.
- Time to `sync`, or the tool that leaves the most unwritten data looks fastest.
- `xs --stats` shows what was sent and how much matched; `-v` on a remote copy ends with the
  bytes on the wire.

## What xs does not do for you yet

All of this is in the [backlog](../backlog.md) under "Settings from the hardware".

- **Detecting a hard drive and choosing `-j1` by itself** (HW-H1.2, HW-H4.4). Today xs only
  recognises removable disks.
- **A worker count for each end**, so an NVMe source can read with eight workers while a hard
  drive writes with one (part of HW-H3.1).
- **Worker counts that follow the cores and the measured throughput** (HW-H3.1).
- **Reading small files in disk order** on hard drives (OPT-F3).
- **Reflinks and in-kernel copies** for local copies (OPT-B1).
- **A send queue sized by the link.** It is a fixed 48 MiB, about 12 s of data on a 4 MB/s link,
  which delays progress and cancellation on slow Wi-Fi.
- **Personal defaults** in `~/.config/xsync/config`, so a host or path can carry its settings
  (P1-15). The file's options apply to every copy today; settings for one host or path are left.

## Where the numbers come from

| Claim | Source | Engine | Strength |
|---|---|---|---|
| 8 readers 3–4× one reader on small files; 16 no better | The compression study, both Raspberry Pis (`parallel.rs`) | Rust | Settled the default |
| 16 workers within noise of 4 on a USB SSD | LC2-psample-local-workers, [experiment-results.md](../experiment-results.md) | C++ | 2 blocks: thin |
| Tuning does not beat the defaults at 10 GbE | G1-10g-large-tune | C++ | 8 blocks |
| Defaults 1.35× a tuned set on a hard drive | P3b-hdd-writeback | C++ | 6 blocks, small files only |
| ssh ceiling at 10 GbE; `--direct` at 1 GbE | [crypto.md](crypto.md#cipher-cost) | Rust | One pair of hosts |
| AES-GCM 1.4–1.7× ChaCha20 at 10 GbE | crypto.md, from the C++ lab | C++ | |
| `-z` free on incompressible data at 1 GbE | N1g-compress-cost, [benchmarks/results.md](../benchmarks/results.md) | C++ | 8 paired blocks |
| `-z` doubles text at 1 GbE; fixed level 3 on a Pi 0.36× | Z3-1g-compress | C++ | 1 block: thin |
| 87–93% of a gigabit link | NE1-wire-or-pi, N1g-compress-cost | C++ | |
| Wi-Fi: 95% of the link on large files, card-bound on small | [research-performance.md](../research-performance.md) §14 | Rust | A shaped link on a stand-in, not a real radio |
| 40 MiB for 400,000 files | [features.md](features.md#8-speed-and-scale) | Rust | |

The C++ engine was retired on 2026-12-20. It spoke the same protocol with the same defaults, but
its timings are not the Rust engine's. The hard-drive, RAID, card and network-mount advice has no
measurement behind it yet.
