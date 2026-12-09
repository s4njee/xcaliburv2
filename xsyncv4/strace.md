# Why is xs slower than rsync at copying to a USB drive? A plan with strace

*An investigation in progress, 2026-10-18. This describes the method and the predictions.
The numbers from the profile will be added once it has run.*

xs is a parallel rsync work-alike. Over a network it is usually the faster of the two.
Between the Mac and mars it copies the 20 GB psample tree 3.7 times faster than
`rsync -aH`, and a no-op re-sync of a deep tree up to 6.7 times faster. So the first
results from a new experiment were a surprise. On a Raspberry Pi 5, copying the same
tree from its NVMe drive to a Samsung T5 on USB, with no network involved, xs came
second to rsync.

This article is about how I plan to find out why, using `strace` as the main instrument.
It is also about where strace's evidence stops, because this project has been misled by
an accurate trace before.

## The finding

The experiment is LC1, the first node of a decision tree (T14) that runs on its own
benchmark runner on the Pi. Every sample copies psample (21,045,458,323 bytes:
711,103 files in 547,983 directories, with 14 hard links) from the Pi's NVMe home to the
T5. The page cache is dropped before each copy, as it would be on the first backup
after a boot. psample is five times the Pi's 4 GiB of memory, so a "warm" copy would
mean nothing here anyway.

The harness runs every tool once per block, in a random order, so that a slow minute
on the Pi hurts all of them together rather than one. It times each copy until the data
is on the drive (`sync -f` on the destination filesystem), and checks every copy
against the corpus manifest. Three of LC1's four blocks have finished:

| Tool | Wall time | Kernel CPU | User CPU | Final sync | Involuntary switches |
|---|---|---|---|---|---|
| `rsync -aH` | 209–214 s | 145–155 s | 79 s | 0.6 s | ~81,000 |
| `xs -aH` | 228–261 s | 214–238 s | 23 s | 0.8 s | 121,000–142,000 |
| `cp -a`, `cp -r` | 238–251 s | 113–122 s | 5 s | 0.7 s | ~2,500 |
| one `tar` stream | 253–277 s | 162–181 s | 19 s | 0.3 s | 44,000–80,000 |

xs is 9–25% slower than rsync. Three things about these numbers shape the
investigation.

**It isn't the drive.** Every tool leaves under a second of data to flush when it exits.
21 GB in 210 s is about 100 MB/s, while the T5 sustained 316 MB/s of synced writes in its
own test, with its slowest round only 1.1 times its fastest. This copy is limited by
work per file, not by bytes: about 3,400 files a second, plus 2,600 directories.

**The extra time is kernel time.** xs spends 60–90 s more system CPU than rsync on the
same copy. Its user CPU is a third of rsync's: even locally, rsync builds and sorts a
complete file list and passes every file through its protocol between its own
processes. The gap is therefore not in xs's own code but
in what it asks the kernel to do, or in how its threads take turns doing it.

**xs's threads are competing.** It has about 50% more involuntary context switches than
rsync. By default xs uses one worker per core, so four on the Pi. Four workers, a
scanner and the kernel's own writeback threads share four cores, and the scheduler is
busy moving them on and off.

That is the profile of a problem strace can help with. Had the gap been in user CPU, a
sampling profiler would be the tool. Had both CPU figures been low with the wall time
long, the program would be waiting, and strace would show little. Here the excess is
kernel time made of system calls, and strace counts system calls.

## The first lead, and why it was wrong

Before running anything, I read xs's local copy path, `src/local.cpp` and `src/fs.cpp`.
One function looked like the answer. `out_clone_data` tries a reflink clone
(`ioctl(FICLONE)`) and, when the filesystem refuses, truncates the new file to zero
before copying it byte by byte. Between two different drives a clone can never work. If
xs tried it for every file, that would be 711,103 failing ioctls plus 711,103
`ftruncate` calls, and on ext4 a truncate is a journaled metadata change. rsync makes
neither call.

Then I read the caller. xs only tries the clone for files of at least 1 MiB, and only
when both sides are btrfs or XFS, the filesystems where `copy_file_range` is a native
reflink rather than a slow generic copy. On ext4 to ext4 the probe never runs.

So the first lead died on a second reading of the source, before a single trace. That
is worth saying because it is the usual failure here: a plausible mechanism, found by
reading code, that does not apply on this path. A count from strace would have shown it
just as quickly, as zero `ioctl` calls.

## The second lead: one lock for every file

Every destination file goes through two functions in `src/fs.cpp`. `out_open` creates
the file: it checks the destination name, creates a temporary file beside it and opens
it. `out_finish` completes it: it sets the mode and times, then renames the temporary
file over the real name. Both begin the same way:

```cpp
std::lock_guard<std::recursive_mutex> lock(output_mu);
```

and hold that global lock for their whole body. The campaign plan
([experiments.md](experiments.md)) already lists this as hypothesis H5. It also lists
narrowing those critical sections as code candidate E5a, which has never been built.

Consider what that means on this copy. Four workers each read a file, then queue for one
lock to create its output, and queue again to finish it. Creating and renaming a file on
ext4 are journaled metadata operations, each a few tens of microseconds on a Pi. With the
lock held across them, xs's file creation is effectively single-threaded. And it pays
for parallelism it cannot use:
- a futex wait and wake for every hand-off of the lock;
- a context switch when a woken worker finds the CPU busy;
- the cache misses of moving that work between cores.

rsync's receiver creates files from one process, with no lock to pass around.

This would explain all three features of the data: extra kernel time (futex calls and
scheduling), extra involuntary switches, and no extra pressure on the drive. But it is a
hypothesis built from reading code, like the first one, and it makes testable
predictions. That is where strace comes in.

## Step 1: confirm the gap on a smaller tree, without strace

strace slows every system call, and slows a program that makes more of them more. So a
time measured under strace is never a fair comparison. Before tracing anything, I time
both tools once without it, on the tree I will trace.

psample takes four minutes a copy. The per-file costs I am after show just as well on
`real-congress`: 216,000 small JSON and XML files, a tree that is already on the Pi.
On the T5 with caches dropped, the commands are:

```sh
sudo -n xsbench-helper drop-caches
/usr/bin/time -f "xs wall %e user %U sys %S" xs -aH --no-progress SRC/ /mnt/ssd/xsbench/work/profile/xs/
sudo -n xsbench-helper drop-caches
/usr/bin/time -f "rsync wall %e user %U sys %S" rsync -aH SRC/ /mnt/ssd/xsbench/work/profile/rsync/
```

If xs is not behind rsync on this tree as well, congress is the wrong tree to trace, and
I will trace psample, accepting the time it takes. The Pi's own runner is paused
throughout, so the trace and an experiment never overlap.

## Step 2: count the system calls

```sh
strace -f -c -o xs.strace    xs -aH --no-progress SRC/ DEST/
strace -f -c -o rsync.strace rsync -aH SRC/ DEST2/
```

`-f` follows every thread and child process. Without it the counts would miss nearly all
the work: xs does its copying on worker threads, and a local rsync forks into a sender
and a receiver. `-c` prints one row per system call: calls, errors, and system time.

The raw totals mean little. The comparison is **per file**: divide each row by 216,000,
and the directory calls by the directory count. Then put xs's rows beside rsync's, call
by call. Each hypothesis predicts a different table:

| If the cause is… | the counts should show… |
|---|---|
| contention on `output_mu` | `futex` calls on the order of one or more per file for xs, against a handful for rsync; `futex` near the top of xs's wall-time summary (`-c -w`) |
| redundant metadata calls | more `fstatat`, `statx`, `openat` or `fchmodat` per file for xs than for rsync |
| the temporary file and rename | `renameat` taking a large share of system time (rsync renames too, so the comparison is per call) |
| something failing and retrying | a large errors column, as with T1's `EAGAIN` writes (below) |
| expensive reads or writes | `read`/`write`/`pwrite64` far above rsync's per byte |

Two summaries answer different questions. The default `-c` shows where the kernel's CPU
went, which is the gap we measured. `-c -w` shows wall time per call, including time
asleep in a futex waiting for a lock. If the lock hypothesis is right, the first summary
shows many cheap futex calls and the second shows them costing far more.

## Step 3: look closer, narrowly

When a row stands out, I trace just those calls, with their durations and paths:

```sh
strace -f -e trace=futex,openat,renameat,fchmodat,utimensat -T -y -o detail.txt xs -aH …
```

The `-T` durations show whether the cost is many cheap calls or a few slow ones. The
`-y` paths show which files they touch. Where the build allows it, `-k` prints a stack
trace for each call. For a futex, that settles which lock it is, because a stack through
`out_open` or `out_finish` points at `output_mu` and nothing else.

If `perf` is usable on the Pi (it depends on `kernel.perf_event_paranoid`),
`perf trace -s` gives similar per-call counts with far less overhead, which makes a good
cross-check that strace did not create the contention it reports.

## What strace can't tell me

Three distortions matter for this investigation in particular.

**strace changes how threads run.** Each system call stops the traced thread twice while
strace looks at it. That serializes threads that would otherwise overlap, so contention
can grow or shrink under the trace. Futex counts from strace are a lead, not a
measurement. That is one more reason the decision is left to the lab.

**Some waiting makes no system call.** An uncontended mutex is taken entirely in user
space, and a spinning thread is invisible. If the lock is the problem, strace sees only
its contended moments, which is exactly what we care about. But a count of zero would
not prove the lock is cheap.

**Cache state changes the cost but not the calls.** A warm copy issues the same calls as
a cold one, with different system times. I trace the state LC1 measured: cold.

## The cautionary tale: T1

This project has been here before. On the gigabit wire, with the Pi sending, xs was 3–4%
slower than rsync on large mixed trees (tuning target T1). strace on the Pi showed:
- the sender made 135,000 writes for 1.33 GiB, 31% of them failing with `EAGAIN`;
- it also made 98,000 `ppoll` calls;
- it was feeding ssh through a non-blocking 64 KiB pipe in pieces of about 15 KiB, where
  rsync made 72,000 writes and none failed.

It was a vivid trace with an obvious fix. T1b tested that fix in the lab: a 1 MiB pipe,
and 256 KiB and 1 MiB writes. Nothing changed. The real cause was found by T1c and
T1f. It was the number of sending workers competing with ssh for four cores, and one
sending worker closed the gap. The trace was accurate. The cause it suggested was not
the one that mattered.

The lesson I take from it: **strace produces candidates, and the paired experiment
decides.**

## Step 4: test it the way the lab tests everything

Two things in T14 already test parts of this, and are queued behind LC1 on the T5's
runner:

- **LC2** runs xs with 1, 2, 8 and 16 workers against its default of four. If one lock
  serializes file creation, extra workers buy nothing but contention, and `-j1` or `-j2`
  should be no slower, and plausibly faster. That is cheap evidence for or against the
  lock, and needs no new build.
- **LC3** runs xs with `--no-atomic`, which writes directly to the final name, with no
  temporary file and no rename. It also tests eager writeback, which flushes dirty data
  early. If the rename is expensive, `--no-atomic` shows it. If the time is lost before
  the data reaches the drive, eager writeback will not help, and LC1's sub-second final
  syncs already suggest it will not.

If strace and LC2 point at `output_mu`, the fix is a code change: hold the lock only
around the steps that need it (the checks that two workers are not writing the same
name) and do the open, chmod and rename outside it. That becomes a commit, and an
experiment:

1. **A build arm against its parent.** The same release build with only the narrower
   lock, compared with the commit before it, so the change is the only difference.
2. **Screen on the cell that showed the gap**: psample to the T5, cold, paired blocks.
3. **Guardrails on cells it should not hurt.** Small and mixed trees over the network,
   where the same functions run on the receiver, and a no-op re-sync. The project's
   adoption rule (section 5.8 of experiments.md) requires a change to be faster in a
   target cell and slower in none, with peak memory up by no more than 10%.
4. **Confirm on fresh blocks.** A screening winner's effect is biased upwards. It is
   measured again on 12 new blocks before it counts.
5. **Trace again.** The futex count per file should have fallen with the change. If the
   copy got faster but the count did not move, the explanation was wrong, even though
   the change helped, and the article will say so.

## What would change the plan

The profile could point elsewhere. If xs makes noticeably more metadata calls per file
than rsync, the work is removing them, and the lock is secondary. If the extra time is
mostly `renameat` and LC3's `--no-atomic` arm is clearly faster, the question becomes
whether the atomic default is worth its cost on a USB drive (rsync renames too, so it
would be a per-call cost question). If LC2 finds two workers faster than four, a smaller
default for local copies on small machines may be the practical fix, as the receiver
default was capped at four after T1e. Whatever the profile shows, the result reaches
the dashboard the same way: as a tree node with a question, an experiment page and a
verdict with an interval.

## Update: what the profile found

*Added the same evening, once LC1 had finished (4 of 4 blocks valid).*

**Step 1 changed the question.** Untraced, with caches dropped, xs copied real-congress
to the T5 in 20.5–21.7 s against rsync's 38.9–39.5 s: about twice as fast. So on this
host xs is not slower at local copies in general. It is slower on psample. That is the
outcome step 1 is there to catch, and congress stayed useful only as a tree to count
syscalls on.

**Step 2, per file of congress (216,518 files, 52,593 directories):**

| | xs | rsync |
|---|---|---|
| All syscalls | ≈6.7 million (31 per file) | ≈4.6 million (21 per file) |
| `futex` | 729,091 (3.4 per file), **45% of xs's syscall time** | none in the top rows |
| `readlinkat` | 578,507, **every one failing** | 0 |
| `openat` / `close` | 906,000 / 1.28 million | 486,000 / 486,000 |
| system time per `read` | 99 µs (one call per file) | 8 µs |
| per `renameat` | 18 µs | 8 µs |
| per `mkdirat` | 62 µs | 23 µs |

Three leads came out of it. There is lock contention in kind (3.4 futex calls per file,
none for rsync). There is a call that fails every time. And every metadata call costs
xs's threads two to three times the kernel time it costs rsync's single process, which
suggests contention inside the kernel (ext4's journal, directory locks) as well as
inside xs.

**Step 3 found the failing call's source.** Tracing only `readlinkat` showed the
pattern: `/home`, `/home/sanjee`, … down to the source root, and `/mnt`, `/mnt/ssd`, …
down to the destination. That is about 11 calls, repeated for each of congress's
52,595 directories. The source is `SourceGuard::excludes` in `src/local.cpp`, which
keeps a local copy out of its own destination. For every source directory it resolved
the full path with `std::filesystem::weakly_canonical`, which under musl means one
`readlinkat` per path component. psample has 547,983 directories, ten times congress, so
this looked like a cost that would show on psample and not on congress, which is exactly
the pattern LC1 found.

**The fix removed the count and not the time.** When no source contains the destination
and `-L` is off, the walk only descends real directories, which resolve under their
source. Only the same inode could then be the destination, and the guard already checks
that with a `stat`. Commit `dd6f5121d506` (branch `engine/local-source-guard`) skips the
resolution in that case. It passes the 231 differential cases, including the ones that
put the destination inside the source. Traced again, it makes **18** `readlinkat` calls
on congress instead of 578,507. But psample, one untraced copy each, caches dropped:

| Build | Time to durable |
|---|---|
| xs, parent | 301 s |
| xs, with the fix | 306 s |
| rsync | 214 s |

The count moved and the time did not. That is step 8's warning case. The wasted calls
were real, and are worth removing for their own sake, but they were not what holds xs
back on psample. A five-second difference on a 300-second copy is inside xs's own spread,
so the fix does not get a two-hour lab screen on this evidence.

**What remains is the lock.** Futex calls are still 45–47% of xs's syscall time with
the fix. xs's times on psample also swing widely: 228–261 s in LC1's blocks and 301–306 s
by hand. Over the same period rsync's held at 209–214 s. Variance like that is what
contention looks like. The next step is the cheapest test of it: the same copy with one
and two workers, by hand, then LC2's paired blocks if they point the same way.

They do point that way. One untraced copy of psample each, caches dropped:

| xs workers | Time to durable |
|---|---|
| 1 (`-j1`) | 298 s |
| 2 (`-j2`) | 230 s |
| 4 (the default on the Pi) | 301 s and 306 s |
| rsync, for reference | 214 s |

One worker is slow, because it leaves no overlap between reading one file and writing
another. Two workers are fastest, close to rsync. Four, the default, are as slow as one.
More workers than the work can use is the signature of contention: they buy nothing, and
their lock hand-offs and kernel contention cost about 70 s. These are single runs, so
they are a lead. LC2 now measures 1, 2, 8 and 16 workers against the default in paired
blocks, and its interval decides. If two workers hold up, there are two kinds of fix to
weigh. One is a smaller default worker count for local copies on small machines, which
needs no new code. The other is narrowing `output_mu`, so that four workers stop costing
more than two (E5a).

## Update: the same method on the Mac, where it found the cause

*19 October 2026.* The Mac ↔ mars experiments had a gap of the same kind. Pulling psample from mars
onto the Mac, rsync was faster than xs on a no-op and on a 1% update. MA7 screened every setting that
might help (`-O`, `--no-atomic`, 8 receiving workers, 4 receiving scanners), and none did. macOS has
no strace, but the method carries over.

**Step 1, the CPU split, from what MA7 had already recorded.** On the no-op, the Mac receiver used
**187 s of kernel CPU against rsync's 24 s**, and doubling the workers doubled it (348 s) without
changing the wall time. The engine's own counters put all 53 seconds in the scan phase, with nothing
transferred. So the kernel time was spent checking 547,983 destination directories.

**Step 2, counting, with `sample` instead of strace.** `sample PID 40` takes call stacks of a running
process every millisecond and needs no root for your own process. Its top-of-stack summary for an xs
no-op pull:

| Call | Samples |
|---|---|
| `openat` | 87,719 |
| waiting on a condition variable | 60,371 |
| `fstatat` | 19,297 |
| `getattrlistbulk` (the directory listing itself) | 6,223 |

**Step 3, attributing.** Walking the call graph, nearly three quarters of the `openat` samples came
from `destination_path_impl` under `destination_open_dir`. To open each destination directory safely,
xs walks its path from the destination root, one `openat` per component, refusing symlinks on the way.
psample's directories average depth 7.6, so that's about 4.2 million opens for a no-op, against
548,000 if each directory were opened from its parent.

**The mechanism.** xs already avoids those walks: a directory keeps its descriptor open and shares it
with its children (`DestinationParent`). But the number kept open at once was the open-file limit
over 8, capped at 256, which is 32 on macOS's default limit and 128 on Linux's. xs never raised the
limit. On a tree with as many directories as files, nearly every directory missed out.

**The change** (`e51c1df1329a`, branch `engine/dest-anchors`): raise a default soft limit towards the
hard one (at most 65,536) and allow up to 8,192 retained parents. A limit set lower on purpose is
respected. It passes the 231 differential cases and the destination-scope tests, updated for the new
budget.

**Step 8, measured again.** The same no-op pull, one run each, back to back:

| | Wall | Kernel CPU | `openat` samples |
|---|---|---|---|
| xs, parent | 50.5 s, 64.0 s | 152 s, 167 s | 87,719 |
| xs, with the change | **29.3 s, 36.6 s** | 63 s, 95 s | 27,904 |
| rsync | 50.0 s, 51.6 s | 26 s | — |

This time the targeted count moved, and the time moved with it. These are hand runs: the lab's paired
blocks still decide. The same walks happen on Linux, where the budget was 128, which fits the extra
`openat` calls strace counted in the T5 local copy (906,000 against rsync's 486,000).

## Checklist

1. A gap with an interval from paired blocks, and its CPU split (user, system, switches).
2. Runner paused; caches as in the cell; the same tree and flags for both tools.
3. One untraced timing of each, confirming the gap on the tree being traced.
4. `strace -f -c` and `-c -w` for each tool; counts per file; compare call by call.
5. A narrow trace (`-e trace= -T -y`, `-k` where possible) of the calls that stand out.
6. A written mechanism, read from the source, and the change it implies.
7. A knob (tunables build) or a build arm, screened and then confirmed in the lab.
8. Trace again after the change: the targeted count should have moved.
