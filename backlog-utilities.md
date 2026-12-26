# xcalibur utilities backlog: xdisk, xnet, xlog, xwho, and disk drilldown in xtop

*Goal:* answer the questions that today need five tools and root: is a drive failing, what is
slowing this machine down, what happened last night, and what is holding this file or port.

*Scope:* four new command-line tools, and one feature of [xtop](tools/xtop/). All five only read. Nothing
here formats, repairs, unmounts, kills or reconfigures; §8 says why, and what would change that.

"Today" was checked on 2026-12-14, as an ordinary user, on two Linux machines: a workstation with 19
drives and two ZFS pools, and a desktop with one NVMe drive and ext4. Items marked **measured** were
run there. Nothing was checked on macOS.

**Priorities:** P1 is worth building for itself, P2 completes a tool, P3 is nice to have.
**Size** is a rough proposal: S is up to a day, M a few days, L a week or more.

---

## 1. The epics

| Epic | What | Works like | Priority | Size |
|---|---|---|---|---|
| E10 | Shared readers: drives, sockets, open files | — | P1 | M |
| E11 | `xdisk`: drive and pool health on every machine | smartctl, `zpool status`, Scrutiny | P1 | L |
| E12 | Disk drilldown in `xtop`: who keeps this drive busy | iotop, `iostat -x` | P1 | M |
| E13 | `xwho`: what is using this file, port or drive | lsof, ss, fuser | P1 | M |
| E14 | `xnet`: who uses the network, and how fast a link is | nethogs, iperf3, mtr | P2 | L |
| E15 | `xlog`: one timeline of every machine's logs | journalctl, lnav | P2 | L |

```
E10 ──┬── E11 xdisk
      ├── E12 xtop drilldown
      ├── E13 xwho
      └── E14 xnet (sockets only)
E15 xlog stands alone
```

**Order:** BLK-1 and BLK-2, then XDISK-1 to 3, XTOP-D1 to D3, XWHO-1 to 3, XNET-1 and 2, XLOG-1 to
3. Each of those steps is useful without the next one.

### 1.1 What every tool here keeps to

- **The suite's contract** (plan.md §5): the options, exit codes, themes, man page and completions
  of the other tools, and `--json` for a result on stdout.
- **No root needed.** A tool shows what an ordinary user may read, and says what it could not read
  and how many entries that hides. It never starts `sudo` itself. Run with root, it shows the rest.
- **Other machines** through `hosts.toml`, ssh or xsh, as `xtop --hosts` does: a sampler runs there
  and ends when its stdin does. Output from another machine never reaches the terminal unescaped.
- **"Unknown" is not "fine".** A missing reading is shown as missing. It never counts as zero or as
  healthy.
- **Linux first.** macOS stories are listed apart, where the system can answer at all.

### 1.2 What an ordinary user can read

This decides most of the design below.

| Source | Gives | Limits |
|---|---|---|
| UDisks2, over D-Bus | SMART health, temperature, hours, bad sectors, self-test result, and how old the reading is | **Measured** on both machines, no root. `smartctl` was refused on the workstation. Not on servers without UDisks2. A drive behind some USB bridges or RAID cards has no SMART at all |
| `zpool status -j` | Pool state, errors, scrub, every member | **Measured**, no root. JSON needs OpenZFS 2.3 or later |
| `/proc/diskstats` | Throughput, requests and busy time of each drive | Everyone can read it |
| cgroup `io.stat` | Bytes per service or app, *per drive* | **Measured**: there on the workstation; on the desktop the `io` controller is not enabled. ZFS writes are charged to nobody |
| `/proc/PID/io` | Bytes per process, over *all* drives | Own processes only: 1,689 readable and 943 refused (**measured**) |
| `/proc/PID/fd` | Open files and sockets | Own processes only |
| `sock_diag` (what `ss` uses) | Every socket, and for TCP its bytes, round-trip time and losses | Its process only if it is yours. No byte counts for UDP, so none for QUIC |
| The journal | System and user logs, with cursors to resume from | **Measured**: kernel lines readable as a member of `wheel` on both machines. Others see only their own |

---

## 2. E10 — Shared readers · P1 · M

Three tools need the same three maps. They belong in shared crates from the start, with the file
system root as a parameter, as `x-hosts`' `HostSampler` has it, so tests run on recorded trees.

**BLK-1 — The map of drives.** M · **Done 2026-12-24**
*As a tool, I want to know that a folder is on a file system, on an encrypted volume, on a partition,
on a drive, so that a path and a drive can be named in one answer.*
- AC: a new library crate, `x-block`, covers partitions, LUKS and LVM (`/sys/block/*/slaves`), md
  RAID, ZFS pools with their members, btrfs on several drives, loop devices, zram and USB.
- AC: each drive has its model, serial, size, bus, and whether it rotates. The stable name
  (`/dev/disk/by-id`) is the key, because `sdq` may be `sdr` after a reboot.
- AC: works both ways, from a path to its drives and from a drive to everything on it.
- AC: a network or FUSE mount says so, and one that hangs holds up nothing else.
- AC: tested on recorded `/sys` and `/proc` trees of both machines, with serial numbers replaced.
- Done: `crates/common/x-block`, `Map`. It never opens a path on a share, so nothing hangs. The trees
  in its tests are made up after a desktop with LUKS and LVM and a machine with 19 drives in ZFS pools,
  md and btrfs. They are not recorded from the two machines, which still have to be tried.

**BLK-2 — Busy time of each drive.** S · **Done 2026-12-24**
*As a monitor, I want requests, throughput, busy time and average wait for each drive.*
- AC: from `/proc/diskstats`, for drives and the volumes on them, without counting anything twice.
  `HostSampler` uses the same code for its busiest drive.
- AC: a drive that comes or goes between samples gives no false rate.
- Note: 100% busy means there was always a request waiting. It is the limit of a hard drive, but not
  of an SSD, which serves many at once. Show the wait time beside it.
- Done: `x_block::Meter`. `HostSampler` uses it, with the same names and numbers as before.

**BLK-3 — Sockets and open files.** M
*As a tool, I want to know which process has this file, socket or port.*
- AC: a library reads sockets with `sock_diag` and open files from `/proc/PID/fd`, `maps`, `cwd` and
  `root`, and joins the two by inode.
- AC: the result says how many processes could not be read.
- AC: a process that ends during the read is left out without an error. A process is known by its id
  and start time, as in xtop.

---

## 3. E11 — xdisk, drive and pool health · P1 · L

**The plan is [tools/xdisk/plan.md](tools/xdisk/plan.md)** (2026-12-14). It adds a desktop app, `xxdisk`, and it is
right where it differs from the stories below.

Nothing in the suite would notice a failing drive. `xtop` shows temperatures, and that is all.

**XDISK-1 — One table of drives.** M
*As a user, I want `xdisk` to show each drive with its health, so that a bad one stands out.*
- AC: one line for each drive: name, model, size, what it holds (pool or mount), health, temperature,
  hours, bad sectors, or wear and spare for an SSD, and the age of the reading.
- AC: health is `ok`, `watch`, `failing` or `unknown`, and gives its reason: "8 sectors waiting to be
  remapped". The rules are written down in the README, with a source for each threshold.
- AC: the worst is first. `--json` has everything, raw values included.
- AC: reads UDisks2 first, then `smartctl --json` if that is allowed. Without either, the health is
  `unknown`.
- AC: never wakes a sleeping drive. It shows the last reading and its age.
- AC: exit code 1 if a drive is failing or a pool is not whole, so that a script can use it.

**XDISK-2 — Pools and arrays.** S
*As a user, I want pools beside their drives, so that I see what a bad drive puts at risk.*
- AC: ZFS, md and btrfs: state, how many more drives can fail, space, fragmentation, the last scrub
  and what it found, and the progress of a rebuild.
- AC: warns when a pool is more than 80% full, or has not been scrubbed for 35 days. Both limits can be
  changed.
- AC: a member's read, write and checksum errors are on that drive's line.

**XDISK-3 — All machines.** S
*As a user, I want `xdisk --hosts all`, so that one command checks every drive I own.*
- AC: the hosts and selectors of `xtop --hosts`. A machine that cannot be reached is a line of its own
  and makes the exit code non-zero.
- AC: `xdisk` must be installed there; if it is not, the message says so.

**XDISK-4 — History and change.** M · P2
*As a user, I want to know what changed, because a count that grows matters more than its size.*
- AC: `xdisk record` saves a reading for each drive under `$XDG_STATE_HOME/xcalibur/xdisk`, by serial
  number, and drops detail older than a year.
- AC: the table marks values that grew over the last 30 days. `xdisk show DRIVE` has the graphs.
- AC: for an SSD, an estimate of the time left at the current rate of writing, once there are 30 days
  of readings, and labelled as an estimate.

**XDISK-5 — Warnings.** S · P2
*As a user, I want to be told when something gets worse, without looking.*
- AC: `xdisk check` compares with the last reading, prints only what got worse, and writes the
  suite's events with `--progress=json`.
- AC: notifies through the code `xt` and `xq` use. The same problem is not repeated every day.
- AC: the README shows how to run it daily with `xt` or a systemd timer. `xdisk` installs neither.

**XDISK-6 — Self-tests.** S · P3
*As a user, I want `xdisk test DRIVE`, to start a drive's own short or long test.*
- AC: asks first, and says how long it takes. The test changes no data, but slows the drive.
- AC: goes through UDisks2, which asks for authorization itself.

**XDISK-7 — Live view.** S · P3
*As a user, I want `xdisk --watch` with throughput and temperature beside health.*
- AC: the drawing and data of XTOP-D1, not a second version of them.

---

## 4. E12 — Disk drilldown in xtop · P1 · M

Refines "Show which disk is full or busy at a glance" in [tools/xtop/backlog.md](tools/xtop/backlog.md). That
item is done when XTOP-D1 and D2 are.

**What a trial by hand showed (measured).** One drive was 101% busy while writing only 7.8 MB/s. No
single source explained it:

1. `/proc/diskstats` said *which drive*: an encrypted USB hard drive.
2. `io.stat` said *which app*: all of it came from one terminal window.
3. `/proc/PID/fd` said *which process*: the only one with files open on that drive, a file copy.

`/proc/PID/io` alone would have misled. Its top entry was a compiler writing 94 MB/s to other places,
and the copy itself showed 113 MB/s, because writes to memory are counted long before the drive gets
them.

**XTOP-D1 — Every drive on one screen.** M · **Done 2026-12-24**
*As a user, I want to open the disk panel and see each drive, so that I find the slow one.*
- AC: `z` on the disk panel lists all drives: busy, read, write, requests, average wait, queue, a
  one-minute graph, temperature, and what is on it. Sorted by busy time.
- AC: members of a pool are grouped under it, and the group folds. Nineteen drives must fit on a
  normal terminal.
- AC: the overview's `disk` line names what the busiest drive holds, not only `sdq`.
- Done: on macOS the list has each drive's throughput only, because the system says no more.
  Temperatures of hard drives are read only after they did something, so a sleeping one sleeps on.

**XTOP-D2 — Who uses this drive.** M · **Done 2026-12-24**
*As a user, I want to press Enter on a drive and see the processes behind it.*
- AC: lists services and apps with their exact rate on this drive, from `io.stat`, and under each its
  processes that have files open there.
- AC: each line says how it is known: `measured` on this drive, or `likely`, meaning the process has
  files open on it and does I/O somewhere.
- AC: says what it cannot see: processes of other users, ZFS writes, and a machine without the `io`
  controller. For ZFS it offers the likely processes for the pool.
- AC: the rates of the list and the drive's own rate are both shown. They may differ while writes wait
  in memory.
- Done: tried in a Linux container with two services and one drive. ZFS and encrypted drives are only
  covered by tests on made-up trees.

**XTOP-D3 — Which files.** S · **Done 2026-12-24**
*As a user, I want to see what a process reads and writes there.*
- AC: the process detail lists its open files on that drive, the position in each, and how fast that
  moves (`/proc/PID/fdinfo`). Read only while it is open.
- Done.

**XTOP-D4 — Cost.** S · **Done 2026-12-24**
*As a user, I want xtop to stay cheap.*
- AC: open files are read only while the drilldown is open, and at most every two seconds.
- AC: with it closed, a sample takes no longer than before, measured on a machine with 2,500 processes.
- Done: a thread of its own looks, and it ends when the view closes. With it closed, a sample takes
  0.35 ms for sensors and drives instead of 0.33 ms, with 2,500 processes in a container.

**XTOP-D5 — On other machines.** S · P2 · **Done 2026-12-24**
*As a user, I want the drilldown under `xtop --host`.*
- AC: the viewer asks for it over the sampler's stdin, as it does for the interval. An older xtop there
  ignores the order, and the viewer says that it is not available.
- Done: `drive ORDER` on the sampler's stdin.

**XTOP-D6 — Exact numbers with root.** M · P3 · **Dropped 2026-12-24, after a trial**
*As an administrator, I want exact I/O for each process on each drive.*
- AC: with the right capability, uses the kernel's block tracepoints. Without it, nothing changes.
- AC: first a short trial that measures its cost under load, and whether ZFS can be covered at all.
- Trial, 2026-12-24, in a container on Linux 7.0 (ARM64), with a small BPF program on
  `block:block_bio_queue` that adds up bytes for each process and drive:
  - Exact: it counted every byte that up to 8 threads read from a RAM disk.
  - Cheap: about 75 ns for each request, and 150 ns with 8 threads at 9 million requests a second. A drive
    that does 100,000 a second would cost less than 1% of a core.
  - But ordinary writes are not the program's. The kernel writes them out later, and they are counted for
    `kworker`. Only direct I/O and reads that miss the cache are the program's; of a write with `fsync`
    a part is.
  - ZFS was not tried: this kernel has none. ZFS hands its writes to threads of its own, so the same is to
    be expected there.
  - It takes root, or the capabilities for BPF and for performance events.
- Dropped: it would be exact where xtop is right already, and would name `kworker` where people want to
  know the program. The services' numbers (XTOP-D2) do include late writes.
- To pick it up again: worth it if direct I/O matters, as with databases, or if late writes can be traced
  to the program that made them. The trial's program adds up `nr_sector` by process and `dev`.

---

## 5. E13 — xwho, what is using this · P1 · M

**XWHO-1 — Ask about anything.** M
*As a user, I want `xwho THING`, so that I need not remember which tool answers.*

| Command | Answers |
|---|---|
| `xwho /mnt/usb` | Everything with a file, folder or program open below it |
| `xwho :8080` | Who listens there, and who is connected |
| `xwho /dev/sdb` | Mounts, pools, encryption, swap and processes on the drive |
| `xwho 4213` | What this process has open, with its parents and its service |
| `xwho firefox` | The same, for processes of that name |

- AC: a name that could mean two things asks for `--file`, `--port`, `--drive`, `--pid` or `--name`.
- AC: each answer has the process, its user, its command, its service, and how it uses the thing:
  reads, writes, runs it, or works in that folder.
- AC: exit code 0 if something uses it and 1 if nothing does. If some processes could not be read, it
  says so, and never claims "nothing" outright.

**XWHO-2 — Why can't I unmount this.** S
*As a user, I want every reason, not only the processes.*
- AC: `xwho --unmount /mnt/usb` also finds mounts below it, loop devices, swap files, NFS exports,
  containers, and the kernel itself as holder.
- AC: prints what would free it, for the user to run. It runs nothing.

**XWHO-3 — Deleted but still open.** S
*As a user, I want to find the space that `df` misses and `du` cannot find.*
- AC: `xwho --deleted` lists files that are deleted but open, with their size and process, largest
  first.

**XWHO-4 — Ports.** S
*As a user, I want `xwho --listening` to show what is open to the network.*
- AC: separates this machine only, the local network, and every address.
- AC: names the container or service behind a port where it can.

**XWHO-5 — On other machines, and live.** S · P2
- AC: `xwho --host NAME :8080`, and `--hosts all` for "which of my machines listens there".
- AC: `--watch` updates until nothing uses it any more, then ends, so a script can wait for a drive.

**XWHO-6 — From the other tools.** S · P3
- AC: `xtop` and xxplorer show the same answer, through the library, when a delete or an unmount is
  refused.

---

## 6. E14 — xnet, the network · P2 · L

**State on 2026-12-26.** XNET-1 to XNET-5 are done and in main; [tools/xnet/README.md](tools/xnet/README.md) says
how each one works. XNET-6 is deferred. On macOS the traffic view and the link test work, but the link test
reports the Linux-only checks as unavailable, and `xnet path` needs Linux.

**XNET-1 — Who uses the network.** M · **Done**
*As a user, I want `xnet` to show each process and its traffic, so that I find what fills the link.*
- AC: a live table: process, download, upload, connections, and the machine at the other end.
- AC: from `sock_diag`'s TCP counters, without root, for your own processes. The rest is one line,
  "other users and UDP": the interface's total less what is accounted for.
- AC: says clearly that QUIC is in that line, since browsers, and `xsh`, use it.
- AC: connections that open and close between two samples are missed. The total still shows them.
- AC: names of other machines are looked up only with `--names`, because a lookup tells a DNS server
  what you are connected to.

**XNET-2 — How fast is this link.** M · **Done**
*As a user, I want `xnet test apollo`, so that I know what a copy could reach.*
- AC: measures both directions, with one and with several streams, and CPU use at both ends.
- AC: starts the other end over ssh or xsh, on a port it picks, accepts only this run, and stops it
  afterwards. No service stays behind.
- AC: takes ten seconds unless told otherwise, says first how much data it may send, and can be held to
  a rate (`--limit`).
- AC: also times the link's response while it is full. A fast link that answers slowly is a fault too.
- AC: runs at normal priority, and warns when its own class is lower. [tools/xsh/tuning-notes.md](tools/xsh/tuning-notes.md)
  records a result that was half the real one for that reason.
- AC: agrees with `iperf3` within 5% on the same link, on an idle machine.

**XNET-3 — What limits it.** S · **Done**
*As a user, I want to know why the link is slower than it should be.*
- AC: reports the speed and duplex of both adapters, the packet size along the path, Wi-Fi signal,
  losses and retransmissions, a core that is full, and adapter features that are off.
- AC: each finding comes with its number. What was not checked is listed too.

**XNET-4 — Where the delay is.** M · P2 · **Done**
*As a user, I want `xnet path HOST`, to see which hop loses packets.*
- AC: needs no root, through the kernel's unprivileged ICMP sockets where they are allowed.
- AC: explains that loss at one hop which does not go on to the next is harmless.

**XNET-5 — All machines.** S · P2 · **Done**
*As a user, I want `xnet test --hosts @lan`, a table of every pair.*
- AC: one pair at a time, so that the tests do not disturb each other. Says how long it will take and
  asks first.

**XNET-6 — UDP and QUIC for each process.** M · P3 · deferred
- AC: a trial of its own decides. XTOP-D6's showed that such counting is cheap, and was dropped for a
  reason that is only about disks.

---

## 7. E15 — xlog, one timeline · P2 · L

The name is taken by an amateur radio logbook in Debian and the AUR. No large distribution installs it
by default, so plan.md §2.1 allows it. XLOG-1 confirms the name before anything is published.

**XLOG-1 — Read and follow.** M
*As a user, I want `xlog` to show the journal readably, and `xlog -f` to follow it.*
- AC: reads `journalctl --output=json`, so it needs no library and works over ssh.
- AC: time, machine, service, and the message, coloured by severity. Identical lines fold into one with
  a count.
- AC: the filters have plain names: `--since "2 hours ago"` through `x-time`, `--service`, `--level`,
  `--kernel`, `--boot`, and text or a regular expression.
- AC: escape sequences and control characters in a message are shown, never obeyed.
- AC: says when the user may see only their own logs.

**XLOG-2 — Several machines.** M
*As a user, I want `xlog --hosts all --since 22:00`, so that I see what happened everywhere, in order.*
- AC: merges by time. It measures how far each machine's clock is off and shows it when it is more than
  a tenth of a second.
- AC: with `-f`, a slow or lost machine does not hold up the others. It resumes from its journal cursor,
  so that nothing is lost or shown twice.
- AC: filters run on the other machine, so only matching lines are sent.

**XLOG-3 — What went wrong.** M
*As a user, I want `xlog why`, a short list of the likely causes of trouble.*
- AC: recognises a set of written rules: out of memory, drive and file system errors, services that fail
  or restart in a loop, overheating, GPU resets, a link that drops, an unclean shutdown.
- AC: each finding shows its lines from the log. It reports what the log says, and does not guess.
- AC: `xlog why --boot -1` answers "why did it restart".

**XLOG-4 — The suite's own runs.** M · P2
*As a user, I want xcalibur's jobs in the same timeline, so that "the disk was full" is next to "the
copy failed".*
- AC: reads the NDJSON of [docs/events.md](docs/events.md), from files or stdin.
- AC: first decide where runs are kept. Today events go to stderr and are gone unless someone saves
  them; only a few tools, such as `xq`, keep a record of their own.
- AC: never shows secrets or whole command lines that the tool itself would hide.

**XLOG-5 — Browse.** M · P2
*As a user, I want a full-screen view, to scroll, search and narrow down.*
- AC: on `x-term`, like `xdu`: a histogram of lines over time at the top, the lines below, and the detail
  of one line on Enter.
- AC: opens at once, whatever the size of the journal, by loading only what is shown.

**XLOG-6 — Other files.** S · P3
- AC: plain, JSON and web server logs, also compressed, merged by their timestamps. A line without a time
  belongs to the line before it.

---

## 8. Left out on purpose

- **Changing drives.** Formatting, partitioning, repair, and replacing pool members stay with the
  systems' own tools. A mistake there cannot be undone.
- **Killing from `xwho`.** It names the process; `xtop` and `kill` end it. `fuser -k` shows how easily
  one letter ends the wrong ones.
- **Packet capture.** Wireshark does that. It needs root, and records what others say.
- **A log server.** `xlog` asks the machines when you do. Nothing collects in the background.
- **A daemon for `xdisk`.** A timer is enough for readings that change daily.

## 9. Open questions

1. Should `xdisk record` and a recorder for xtop (samples of the last days, wall power included) share
   one store? If both are wanted, decide before XDISK-4.
2. Where do the suite's runs keep their events (XLOG-4)? That is a question for every tool, and belongs
   in plan.md §5.2.
3. Is a small privileged helper acceptable for XNET-6? Without one, it stays limited to root. That is the owner's decision.
4. macOS: drives through `diskutil` and IOKit, sockets through `libproc`, logs through `log show`. None of
   it has been tried. `xwho` and `xlog` look the most likely to carry over.
