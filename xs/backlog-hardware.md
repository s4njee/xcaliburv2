# Hardware backlog: choosing settings from the hardware at each end

xs-rs runs on very different machines: a Raspberry Pi with a microSD card, a MacBook Pro M1 Max
on APFS, a 16-core amd64 workstation on NVMe, and a NAS with a raidz2 pool of spinning disks.
Today every one of them gets the same settings, fixed at build time. This backlog describes how
xs-rs could look at the hardware on both ends, choose settings that suit the pair, and keep
adjusting them while it runs.

It is written as epics (H1–H14) and user stories. Each story has acceptance criteria that can be
measured on the lab's hosts.

Related files:

- `backlog-optimize.md` holds the individual speed, CPU and memory items. Several epics here
  supply the decision those items need (when to use a cipher, a read order, a buffer size).
- `research-performance.md` Part II holds the Pi work, and the measurements quoted below.
- `experiments.md` holds the hypotheses H18 (worker optimum tracks storage) and H19 (the
  receiver's filesystem sets the create ceiling), which this backlog turns into behaviour.

## Contents

1. Principles
2. What is fixed today
3. What can be detected
4. Hardware profiles
5. Pairs: which end binds
6. Epics and stories
7. Order of work

---

## 1. Principles

- **Probe, then plan, then adapt.** Detect the hardware at both ends, choose starting settings
  from rules, then let the running transfer correct them from what it measures. Rules get the
  start right; feedback fixes what the rules missed.
- **The user always wins.** An explicit flag (`-j`, `--compress-level`, `--bwlimit`, and new
  ones such as `--memory`) overrides the plan. `--tuning=off` restores today's fixed defaults.
- **Every choice is visible.** `--tuning=show` prints what was detected, what was chosen and why,
  in one short table. `--stats` records the final settings, so a benchmark can be explained
  afterwards.
- **No choice without a measurement.** A rule is added only with a result on the lab's hosts
  that shows it helps, and does not regress the others beyond noise (backlog-optimize.md, "How
  to read an item").
- **Detection must be cheap and safe.** It reads `/sys`, `/proc`, `sysctl` and `statfs`, and
  runs no command that needs root. It finishes in a few milliseconds and is cached per device.
  Nothing it learns leaves the two ends.
- **rsync compatibility stays.** Tuning changes how xs-rs does the work, never what it does to
  the files.

---

## 2. What is fixed today

| Setting | Today | Where | Depends on hardware? |
|---|---|---|---|
| Sending workers | 8 | `parallel.rs` `DEFAULT_SENDER_JOBS` | Storage type, cores |
| Receiving workers | 4 | `parallel.rs` `DEFAULT_JOBS` | Filesystem create rate, cores |
| Worker cap | 64 | `MAX_WORKERS` | Cores, memory |
| Large file split | files of 32 MiB or more, in 4 MiB ranges, with explicit `-j` | `RANGE_MIN`, `RANGE_SPAN` | Storage parallelism (NVMe yes, HDD no) |
| Small-file cutoff | 512 KiB | `protocol.rs` `SMALL_MAX` | Latency, memory |
| DATA block | 1 MiB | `BLOCK_TARGET` | Memory, link rate |
| Outbox bound | 48 MiB | `transfer/outbox.rs` | Memory, link rate × RTT |
| Walk window | 32k entries | `sender.rs` `WALK_WINDOW` | Memory, RTT |
| Compression | zstd, level adapted to link rate and this machine's speed | `-z`, auto on pushes | CPU at both ends, link |
| Delta | above 1 MiB, blocks up to 256 KiB | `delta.rs` | CPU, storage read rate |
| Publication | temporary name and rename for replaced and large files | default | Filesystem (rename and fsync cost) |
| Directory creation | each directory created with its own listing | default | Card and HDD write patterns |
| malloc arenas | 2 (glibc) | `buffers.rs` | Memory |
| ssh cipher | whatever ssh negotiates | — | AES instructions at both ends |

None of these looks at the machine. The defaults were chosen on the LAN pair (freya and the
Mac) and checked on the Pi stand-in.

---

## 3. What can be detected

| What | Linux | macOS | Cost |
|---|---|---|---|
| Cores, threads, core types | `sched_getaffinity`, `/sys/devices/system/cpu/*/cpu_capacity` (big.LITTLE), `/proc/cpuinfo` | `sysctl hw.perflevel0.physicalcpu`, `hw.perflevel1.*` (P and E cores) | µs |
| CPU features | `getauxval(AT_HWCAP)`: AES, PMULL, SHA2 on ARM; `cpuid`: AES-NI, AVX2, AVX-512, VAES on x86 | `sysctl hw.optional.*` | µs |
| Clock and throttling | `/sys/devices/system/cpu/cpu*/cpufreq/`, `/sys/class/thermal/` | `pmset -g therm` (no root), `NSProcessInfo.thermalState` | ms |
| Memory | `/proc/meminfo` `MemAvailable`; cgroup `memory.max` and `memory.current` | `sysctl hw.memsize`, `vm_stat` | µs |
| CPU quota | cgroup `cpu.max` | — | µs |
| Filesystem of a path | `statfs` `f_type` (ext4, xfs, btrfs, zfs, nfs, cifs, vfat, exfat, tmpfs, fuse) | `statfs` `f_fstypename` (apfs, hfs, msdos, exfat, smbfs, nfs) | µs |
| Device behind a path | `stat` `st_dev` → `/sys/dev/block/MAJ:MIN` → `queue/rotational`, `queue/nr_requests`, `device/model`, `removable`, the transport (`nvme`, `usb`, `mmc`) | `getattrlist` and IOKit: `Solid State`, `Protocol` (`Apple Fabric`, `USB`, `Thunderbolt`) | ms, cached |
| md RAID | `/sys/block/mdN/md/level`, `raid_disks`, `chunk_size` | — | ms |
| ZFS pool layout | `/proc/spl/kstat/zfs/`, dataset properties through `zfs get -Hp` (no root): `recordsize`, `compression`, `sync`, `atime`; vdev type and width from `zpool status -P` | the same where OpenZFS is installed | 10–50 ms, cached |
| btrfs profile | `/sys/fs/btrfs/UUID/allocation/data/` (`raid1`, `raid10`, `single`), `devices/*/` rotational flags | — | ms |
| Free space | `statvfs` | `statvfs` | µs |
| Link | RTT from the handshake; bandwidth from the first seconds; `/sys/class/net/IF/speed`, Wi-Fi from `/proc/net/wireless` | `getifaddrs` media, `networksetup` | ms |
| Power | `/sys/class/power_supply/*/online`, `capacity` | `pmset -g batt`, Low Power Mode | ms |
| Virtualisation | `/sys/class/dmi/id/sys_vendor`, `/proc/1/cgroup`, `systemd-detect-virt` | — | µs |

Detection runs on each end for its own side. The client and server exchange a short summary in
the handshake (H1), so each side can plan for the pair.

---

## 4. Hardware profiles

A profile is a starting point, not a mode: detection sets each value from what it finds, and
the profiles below are the common combinations used to write and test the rules.

### P1. Low-power ARM with a card: Raspberry Pi Zero 2 W

- 4 × Cortex-A53 at 1 GHz, **no AES instructions**, 512 MB of RAM, a microSD card on a 25 MB/s
  bus, 2.4 GHz Wi-Fi.
- Binds on: memory (whether the copy finishes at all), sshd's ChaCha20 and the card's random
  writes. The card wasted a third of its throughput on directory order (research-performance.md §14).
- Wants: a memory budget of tens of MiB, workers equal to cores, ChaCha20 for ssh and QUIC, low
  or no compression on the receiver unless the link is very slow, large sequential writes,
  directories created with their listing, no second hash pass where the transport already
  protects the data.

### P2. Raspberry Pi 4 and 5

- Pi 4: 4 × A72, no AES. Pi 5: 4 × A76 with AES and PMULL, 4–8 GB, NVMe or USB SSD, gigabit.
- Binds on: CPU for crypto on the Pi 4; the gigabit link on the Pi 5.
- Wants: ChaCha20 on the Pi 4, AES-GCM on the Pi 5, normal memory budgets, SSD rules for NVMe
  and HDD rules for a USB hard disk.

### P3. Apple silicon laptop: MacBook Pro M1 Max

- 8 performance and 2 efficiency cores, 64 GiB, APFS on a fast internal SSD, often on battery,
  often behind a USB or Thunderbolt Ethernet adapter (the lab's USB adapter holds TCP to about
  3 Gb/s).
- Binds on: APFS metadata (creates, renames, `fsync` is expensive on APFS), the adapter, and
  Spotlight indexing what is written. Mac no-ops spread from 20 to 30 s (backlog-optimize G6).
- Wants: workers on performance cores (QoS user-initiated), `clonefile` for local copies,
  `getattrlistbulk` (already used), fewer `fsync`s, a lower thread count and no compression on
  battery, and detection of the adapter's real ceiling.

### P4. Workstation: Ryzen 9 7950X, NVMe, 10 GbE

- 16 cores and 32 threads on two CCDs, 64 GiB, AES-NI and VAES, NVMe (the lab's is QLC), 1 to
  10 GbE.
- Binds on: one ssh stream (AES-GCM capped the C++ engine at 8–9 Gb/s), and the QLC drive's
  write cliff once its SLC cache fills.
- Wants: more workers and deeper I/O queues, large-file ranges, compression only when the link
  is the bottleneck, several streams at 10 GbE (F9), and detection of write-rate collapse.

### P5. NAS with spinning disks: a raidz2 pool

- A 17 TB raidz2 pool, about 33M inodes, a large ARC in RAM.
- Binds on: seeks. Small-file reads are seek-bound, and the walk reads in name order, not disk
  order (backlog-optimize F3). On writes, raidz pays parity on every partial record, and many
  concurrent small writes become random I/O.
- Wants: few readers on a cold cache (but more on a warm ARC; experiments H18 found that a warm
  cache can invert the worker optimum), reads in inode or physical order, record-sized writes
  (`recordsize`, often 128 KiB or 1 MiB), sequential large files, and directory metadata read
  in bulk.

### P6. A single hard disk: USB or internal

- One spindle, 100–250 MB/s sequential and about 100 random IOPS. ext4, btrfs or exFAT.
- Wants: one or two readers and writers, strictly sequential large files, no large-file
  splitting, fewer `fsync`s, and preallocation to limit fragmentation.

### P7. Flash media: USB sticks and SD cards

- FAT32 or exFAT, slow random writes, a controller that prefers aligned writes of its erase
  block size, and a write cache that lies about completion.
- Wants: sequential, aligned writes; one writer; syncing as data arrives so the progress bar is
  honest (the `rs/usb-progress` branch does this); and the FAT rules in backlog-usability.md U14.

### P8. Network filesystems: NFS and SMB as a source or destination

- Every metadata call is a round trip. `stat`, `open` and `rename` cost milliseconds.
- Wants: more concurrency for metadata, not for data; no per-file `fsync`; and xattr and ACL
  probes skipped when the server does not support them, instead of failing per file.

### P9. Containers and VMs

- A cgroup memory limit and CPU quota far below what the host shows.
- Wants: budgets from the cgroup, not from `/proc/meminfo` or the core count. A worker count
  that exceeds the CPU quota only adds throttling.

---

## 5. Pairs: which end binds

The plan is for a pair, not one machine. The slowest stage decides the transfer, and the
settings that matter are the ones at that stage.

| Sender → receiver | Usually binds | Settings that matter |
|---|---|---|
| Workstation → Pi Zero over Wi-Fi | Wi-Fi, then the Pi's CPU and card | Compression on the sender at a level the Pi can decompress; ChaCha20; small memory on the Pi |
| Pi → workstation | Pi CPU (sshd, reading the card) | Cipher; no compression on the Pi; few Pi workers |
| Workstation → Mac | The adapter, then APFS creates | Adapter ceiling; Mac writers on P cores; fewer `fsync`s |
| Mac → NAS (raidz2) | Pool writes on small files | Fewer NAS writers, record-sized blocks, compression on the Mac when the link is the limit |
| NAS (raidz2) → workstation | Pool seeks on small files | Read order, readers by cache state |
| Workstation → workstation, 10 GbE | One ssh stream | Several streams (F9), AES-GCM, no compression |
| Any → USB stick | The stick | One sequential writer, honest progress |
| Any → NFS or SMB | Metadata round trips | Metadata concurrency, no `fsync` |

H2's planner encodes this table as rules over the two summaries.

---

## 6. Epics and stories

Story format: **As** a user of this hardware, **I want** a behaviour, **so that** an outcome.
Acceptance criteria are measurable on the lab's hosts: neo (the Pi stand-in: a Pi 5 that can be
throttled and capped to play a Zero 2 W), freya (7950X, QLC NVMe, ZFS home), mars (7900X, ext4
NVMe, and a btrfs hard disk), the Mac (M1 Max, APFS) and the raidz2 pool.

### H1. Know the hardware at both ends

The foundation. Nothing else can plan without it.

- **H1.1 Probe this machine.** As any user, I want xs-rs to detect its own CPU, memory, cgroup
  limits and power state at startup, so that its defaults fit the machine it runs on.
  - Accept: `xs-rs --probe` prints the summary in under 10 ms on every lab host; the cgroup's
    limits win over the host's totals inside the Pi stand-in's cgroup.
- **H1.2 Probe the storage behind each path.** As any user, I want xs-rs to know whether the
  source and destination are on NVMe, SATA SSD, a hard disk, RAID, ZFS (and its vdev layout),
  btrfs, a card, a USB stick, tmpfs or a network filesystem, so that I/O is planned for it.
  - Accept: correct classification on every lab path, including the raidz2 pool, mars's btrfs
    disk, freya's `/mnt/nvme`, the Mac's APFS and a FAT32 stick; results cached per `st_dev`.
- **H1.3 Exchange summaries.** As a user of two different machines, I want the client and server
  to share their summaries in the handshake, so that each side can plan for the pair.
  - Accept: a new feature bit and an optional frame; an old peer without it gets today's
    defaults; the summary is under 512 bytes.
- **H1.4 Measure the link early.** As a user on any link, I want xs-rs to estimate RTT and
  bandwidth in the first second, so that window and buffer sizes fit the link from the start.
  - Accept: the estimate is within 20% of `iperf3` on the LAN, Wi-Fi and the 10 GbE link.
- **H1.5 Show it.** As a user wondering why a copy is slow, I want `--tuning=show` to print what
  was found at both ends, so that I can see whether detection got it right.

### H2. Plan settings for the pair

- **H2.1 A rule table.** As a maintainer, I want the mapping from summaries to settings to be one
  table of rules, each with the measurement that justifies it, so that rules can be reviewed,
  tested and removed.
  - Accept: each rule has a unit test on synthetic summaries and a pointer to its result in
    `benchmarks/results/`.
- **H2.2 Plan for the bottleneck.** As any user, I want the plan to find the end and stage that
  will bind (section 5), and spend the other end's spare CPU or memory to relieve it, so that
  the slowest part gets the help.
  - Accept: on workstation → Pi Zero over Wi-Fi, the sender compresses and the Pi does not; on
    workstation → workstation at 10 GbE, neither compresses.
- **H2.3 The user overrides.** As an expert, I want any explicit flag to override the plan, and
  `--tuning=off` to restore fixed defaults, so that I can benchmark and work around a wrong rule.
- **H2.4 Record the plan.** As a benchmarker, I want `--stats` and `--progress=json` to include
  the chosen settings, so that a result can be explained later.

### H3. Adapt while running

Rules cannot know a cold ARC from a warm one, or when a QLC cache will fill. Feedback can.

- **H3.1 Worker count by throughput.** As any user, I want xs-rs to add or remove workers while
  throughput keeps rising or starts to fall, so that it finds the storage's optimum without a
  flag.
  - Accept: on the raidz2 pool, cold and warm, it settles within 10% of the best fixed `-j`
    found by a sweep (experiments H18), and does not oscillate.
- **H3.2 Buffers by bandwidth and delay.** As a user on a long or fast link, I want the outbox and
  walk window to grow to the bandwidth-delay product and no further, so that a fast link stays
  full and a slow one uses little memory.
  - Accept: the outbox is under 8 MiB on the Pi's Wi-Fi and fills 10 GbE at 20 ms RTT.
  - Links: backlog-optimize M6 and L2.
- **H3.3 Notice a write-rate collapse.** As a user writing to a QLC SSD or an SMR disk, I want
  xs-rs to notice when write throughput drops after the drive's cache fills, and stop sending
  ahead of it, so that memory does not fill with data the drive cannot take.
  - Accept: on freya's QLC drive, a 200 GB copy keeps the receiver's memory flat through the
    cliff.
- **H3.4 Compression follows both CPUs.** As a user of a fast sender and a slow receiver, I want
  the compression level to account for the receiver's decompression speed, not only the
  sender's, so that the Pi is not made the bottleneck.
  - Accept: workstation → Pi stand-in at 2.4 GHz Wi-Fi rates is not slower with `-z` than
    without.

### H4. Spinning disks and RAID

- **H4.1 Read in disk order.** As the owner of a raidz2 NAS or a single hard disk, I want
  small files read in inode or physical-extent order (`FIEMAP`, or inode number as a proxy), not
  name order, so that the heads seek less.
  - Accept: a cold 100k-file read from the raidz2 pool is at least 30% faster.
  - Links: backlog-optimize F3.
- **H4.2 Fewer readers on a cold pool, more on a warm one.** As a NAS owner, I want the reader
  count to follow the cache hit rate, so that cold runs do not thrash and warm runs are not
  starved.
  - Accept: within 10% of the best fixed `-j`, cold and warm (with H3.1).
- **H4.3 Record-sized writes.** As a user writing to ZFS, I want large files written in whole
  records of the dataset's `recordsize`, and small files batched per directory, so that raidz
  does not pay read-modify-write for parity.
  - Accept: `zpool iostat` write ops per GB fall on a mixed copy to a raidz2 dataset.
- **H4.4 No splitting on one spindle.** As a user of a single hard disk, I want large files read
  as one sequential stream, never split into ranges, so that range splitting does not turn a
  sequential read into seeks.
  - Accept: on mars's btrfs disk, a 10 GB file is read at the disk's sequential rate.
- **H4.5 Preallocate on hard disks.** As a user writing big files to a hard disk, I want space
  preallocated, so that files are not fragmented across the platter.

### H5. SSDs and NVMe

- **H5.1 Deep queues.** As a workstation user, I want more readers and writers on NVMe, up to
  what the cores and the drive's queue take, so that flash parallelism is used.
  - Accept: a local 400k-file copy on freya's NVMe at least matches the best fixed `-j`.
- **H5.2 Clones and in-kernel copies locally.** As a user copying on one machine, I want
  `copy_file_range`, `FICLONE` (btrfs, XFS) or `clonefile` (APFS) when both paths are on the same
  filesystem, so that local copies cost no data movement.
  - Links: backlog-optimize B1 (local copies are where xs-rs is behind C++ xs).
- **H5.3 io_uring for many small files.** As a Linux user with a fast SSD, I want batched
  `openat`/`statx`/`read`/`write` through io_uring where the kernel supports it, so that per-file
  syscalls stop binding small-file copies.
  - Accept: measured against the current threads on freya and mars; adopted only with a gain
    beyond noise.

### H6. Low-power CPUs

- **H6.1 The cipher from the CPU.** As a Pi owner, I want ssh and QUIC to prefer ChaCha20 when
  either end lacks AES instructions, and AES-GCM when both have them, so that crypto costs least
  on the weaker end.
  - Accept: sshd's CPU per GB on the Pi stand-in throttled to Zero speed falls, or matches;
    on the Pi 5's A76, AES-GCM is chosen.
  - Links: backlog-optimize C8; docs/crypto.md.
- **H6.2 A memory budget from RAM.** As a Pi Zero owner, I want every buffer (outbox, walk
  window, pools, queues) sized from one budget derived from available memory, so that a copy
  of a million files finishes in 512 MB.
  - Accept: PI-2's target (peak flat from 100k to 1M files, under 64 MiB on the receiver).
- **H6.3 Skip redundant hashing.** As a Pi owner, I want the per-frame XXH3 check skipped where
  zstd's checksum or the transport's MAC already covers the data, so that each byte is read once.
  - Links: backlog-optimize C3.
- **H6.4 Workers equal to cores.** As a Pi owner, I want workers no more than the cores that are
  free (sshd needs one), so that threads do not fight for four slow cores.

### H7. Apple silicon

- **H7.1 Performance cores for the work.** As a MacBook user, I want worker threads at
  user-initiated QoS on performance cores, and the walk and bookkeeping on efficiency cores, so
  that the copy runs at full speed while plugged in.
- **H7.2 Battery and Low Power Mode.** As a MacBook user on battery, I want fewer workers, no
  compression unless the link needs it, and utility QoS, so that a long copy does not drain the
  battery. `--fast` overrides.
  - Accept: energy per GB from `powermetrics` falls on battery (backlog-optimize E3), with the
    slowdown shown in `--tuning=show`.
- **H7.3 APFS metadata.** As a Mac user, I want fewer `fsync`s (`F_FULLFSYNC` only where
  durability is asked for), batched creates per directory, and `clonefile` locally, so that
  APFS metadata stops binding small-file copies.
- **H7.4 Spotlight.** As a Mac user, I want large destinations written under a folder that
  Spotlight skips until the copy ends, or a note that suggests it, so that `mds` does not compete
  for the disk.
- **H7.5 The adapter's ceiling.** As a Mac user behind a USB Ethernet adapter, I want xs-rs to
  see when the adapter, not the link, is the limit, and say so in `--tuning=show`, so that I know
  what to upgrade.

### H8. Workstations and fast links

- **H8.1 Several streams at 10 GbE.** As a workstation user on 10 GbE, I want data spread over
  several connections when one ssh stream is the limit, so that the link fills.
  - Links: backlog-features F9.
- **H8.2 Spend idle cores on compression only when it pays.** As a workstation user, I want a
  higher zstd level only when the link is slower than compression at that level, so that fast
  links are not slowed by compression.
  - Links: backlog-optimize B2.
- **H8.3 NUMA and CCDs.** As a user of a two-CCD Ryzen or a NUMA server, I want a worker and its
  buffers kept on one CCD or node, so that cache misses across the fabric do not cost throughput.
  - Accept: adopted only if measured on freya's 7950X beyond noise.

### H9. One memory budget

- **H9.1 A budget from both ends.** As any user, I want one memory budget per end, derived from
  available memory and the cgroup, with every buffer drawn from it, so that xs-rs never pushes a
  machine into swap.
  - Accept: `--memory=64M` is honoured on both ends; the default is a fraction of available
    memory, capped.
- **H9.2 Spend memory where it is free.** As a workstation user sending to a Pi, I want the
  sender to hold more of the work (the queue of files to send, compression scratch) and the Pi
  less, so that the small end stays small.

### H10. Flash media

- **H10.1 Aligned sequential writes.** As a user writing to an SD card or a USB stick, I want
  one writer, large writes aligned to the card's preferred size, and no interleaving of files,
  so that the card's controller does not slow to its random-write rate.
  - Accept: on the stand-in's card limits, small-corpus copies reach at least 95% of the
    card's ceiling (research-performance.md §14 measured 89%).
- **H10.2 Honest progress and safe removal.** As a stick user, I want progress to follow the
  device and the end of the copy to mean the data is on it.
  - Links: the `rs/usb-progress` branch; backlog-usability U14 and U15.

### H11. Network filesystems

- **H11.1 Concurrency for metadata.** As a user copying from or to NFS or SMB, I want more
  concurrent `stat`/`open`/`rename` calls and fewer concurrent large writes, so that round trips
  overlap.
- **H11.2 Probe capabilities once.** As an SMB user, I want xattr, ACL and time-setting support
  probed once per destination, not discovered by failing on each file.
- **H11.3 No per-file fsync.** As an NFS user, I want `fsync` deferred to the end (or skipped
  without `--fsync`), so that each file does not wait for the server's commit.

### H12. Containers and VMs

- **H12.1 Respect the cgroup.** As a user running xs-rs in a container, I want worker counts and
  memory taken from the cgroup's `cpu.max` and `memory.max`, so that the container is not
  throttled or killed.
  - Accept: the Pi stand-in's cgroup (400 MB, CPU-capped) is detected without flags.

### H13. Heat and power

- **H13.1 Throttling.** As a Pi or laptop owner, I want xs-rs to notice when the CPU clock drops
  for heat, and reduce compression and workers, so that a sustained copy degrades gently.
  - Links: research-performance PI-8 (sustained throughput and heat).
- **H13.2 Background mode.** As any user, I want `--nice` to lower CPU and I/O priority at both
  ends, so that a long copy does not disturb work on either machine.
  - Links: backlog-optimize D2; backlog-usability U31.

### H14. Proof: a hardware matrix

- **H14.1 A matrix in the lab.** As a maintainer, I want a benchmark plan that runs the same
  corpora across the profiles (Pi stand-in, freya NVMe, mars NVMe and HDD, the Mac, the raidz2
  pool), `--tuning=auto` against `--tuning=off`, so that every rule's effect is measured where it
  applies and checked where it does not.
  - Accept: a `benchmarks/lab` spec, with results under `benchmarks/results/lab/`.
- **H14.2 No regressions.** As a maintainer, I want auto-tuning to be no slower than fixed
  defaults on any cell beyond noise, so that it can be the default.
- **H14.3 Detection tests.** As a maintainer, I want detection tested against recorded `/sys`
  and `sysctl` trees from each lab host, so that a kernel or macOS update that moves a file is
  caught in CI.

---

## 7. Order of work

| Step | Epics | Why first |
|---|---|---|
| 1 | H1 (probe and exchange), H2.3–H2.4 (overrides, recording) | Everything else needs it; on its own it already explains slow runs |
| 2 | H9 and H6.2 (one memory budget) | Finishes PI-2: the Pi must fit before it can be tuned |
| 3 | H6.1 (cipher from CPU), H3.4 (compression for both CPUs) | Biggest effect on the Pi, small code |
| 4 | H3.1 and H4.1–H4.2 (adaptive workers, read order on HDD) | The raidz2 pool is the largest source, and seek-bound |
| 5 | H3.2 (buffers by bandwidth-delay) | Long links and 10 GbE; same work as backlog-optimize M6 |
| 6 | H5.2 and H7.3 (clones, APFS metadata) | Local copies and the Mac, where xs-rs is behind |
| 7 | H10, H11, H12 | Flash media, network filesystems and containers |
| 8 | H7.1–H7.2, H8, H13 | Power, cores and fast links: smaller or narrower gains |
| Throughout | H14 | Each rule lands with its measurement |

### Open questions

- **Where the planner runs.** The client knows both summaries first. But a server-side policy
  (a NAS that never wants more than two writers) should win over a client's plan. One answer:
  each end can cap its own settings, and the client plans within the caps.
- **How fast to adapt.** Feedback that reacts within a second can chase noise. A transfer of a
  few seconds should use the rules alone.
- **Profiles as presets.** Whether to expose `--profile=pi` and the like, or only per-setting
  flags. Presets are easier to explain; per-setting flags are easier to test.
