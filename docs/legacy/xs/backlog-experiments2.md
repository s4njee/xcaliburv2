# Experiments backlog 2 — the most promising ways to make xs-c++ or xs-rs faster

Written 2026-10-22 from everything measured so far: the main lab's reports under
`benchmarks/results/` (113 reports on `main` at 21ae6844), the newer runs that exist only in the
`lab/auto-engineer` worktree (`~/projects/xsyncv4-engineer/benchmarks/results/`: the Mac–mars
contest, the case loop, neo–mars, the WAN profile, the local psample series), the exploration trees
`EXA`/`EXB`/`EXC`, `backlog-auto.md` and `rs/backlog.md` on the automated chains, and a read of the
engine code (`src/` at 21ae6844 with the `tunables` branch's `src/tune.h`; `rs/` at `auto-rs`
cbbde340 and `xs-rs/compress-policy` 07d9127a). The companion
[analysis-20261022T1418Z.md](../../../xs/analysis-20261022T1418Z.md) has the findings this ranking rests on.

Conventions: ratios are arm time ÷ control time with the paired 95% interval, below 1 is faster;
"durable" is time to `syncfs` on the destination. Hosts: neo (Pi 5, 4 cores, Linux), freya (Ryzen
7950X, Linux), mars (Ryzen 7900X; Linux until 2026-10-19, macOS since), the Mac (M1 Max, APFS).
Adoption follows experiments.md §5.8: faster in a target cell, slower nowhere in the confirmation
matrix, RSS up by at most 10%.

Items are ranked by (measured gap) × (confidence in the mechanism) ÷ (cost). Each one names its
evidence, the mechanism in the code, the change, the experiment that decides it, and its size.

---

## 0. Prerequisites: land what is already measured, then re-baseline

Nothing below is worth racing against a build that still has the receiver's global lock. Four
engine changes have paired measurements and none is on `main`:

| Branch / commit | What | Evidence | Status |
|---|---|---|---|
| `engine/receiver-locks` 4c5c425c (= c5b765eb on `auto-cpp`, 1594f4c4 on `experimental`) | `output_mu` split into a shared lifecycle lock + registry mutex; `finalize_tree` parallel per depth | real-congress fresh Mac→mars **0.411 [0.406, 0.415]** (30.2 s → 12.4 s), noop 1.007; CPU ratio 1.019 (`engineer/results/mac-mac/CL-A1-c5b765eb54fc/report.md`) | merged to `experimental` only |
| `engine/receiver-defaults` 98b25056 | receiver auto workers capped at 4; peer exit polled from 1 ms, backing off to 25 ms | E6b: small-flat noop mac→mars 0.862 [0.812, 0.915], tiny-one 0.846–0.878, nothing slower in 240 blocks; T1e small-real noop neo→freya 0.649 [0.562, 0.749] | branch only |
| `engine/dest-anchors` e51c1df1 | raise the soft fd limit and keep up to 8,192 parent directory descriptors (the budget was 0 under macOS's default 256 limit, 128 on Linux) | psample noop onto mars-as-macOS **0.562 [0.489, 0.646]** (25.2 → 14.1 s; rsync 34.3 s), small-deep noop onto macOS 1.433 → 0.982 of rsync (OS1a/OS1b); onto Linux 0.942; hand runs on the Mac 50.5/64.0 → 29.3/36.6 s | branch only; in none of the contest builds |
| `engine/local-source-guard` dd6f5121 | skip `weakly_canonical` per source directory (578,507 failing `readlinkat` on congress) | count 578,507 → 18; time unchanged (301 → 306 s psample; LC6 no effect) | branch only; correct but not a speed item |

**0.1 Merge the four into `main`** (receiver-locks, receiver-defaults, dest-anchors, source-guard),
run the 231 differential cases and `tests/receiver_concurrency_test.py`, build the static release,
stage it on every host (`stage.py build/push`).

**0.2 Re-baseline the three-way contest on the merged build.** 8 of the 22 contest cells (every
fresh small-tree cell of NT1021) raced xs-c++ `fe012667`, which predates the lock split; the no-op
cells raced `52d76dbc` without anchors. Re-run NT1021's matrix (small-flat, small-deep,
mixed-bimodal, real-congress × fresh, noop, update-10pct × both ways, 8 blocks) with the merged
xs-c++ beside xs-rs `e671c84a` and rsync. This is the new zero for every item below, and it decides
whether xs-rs's 2× lead on fresh small trees survives the C++ fix (CL-A1 suggests the merged build
is already ahead on real-congress fresh push: 12.4 s against xs-rs's 14.7 s the same day).

**0.3 Re-profile on the merged build.** The only receiver `strace -f -c` on record
(`neo-vpsb/profile/20261021T164107Z/`) is of `0c94b3d7`, before the lock split: futex was 62% of
the receiver's syscall time. Repeat it (neo→freya over the LAN and neo→vpsb over 122 ms, both
tools, `-c` and `-c -w`) so items 1 and 2 start from counts that reflect the current code.

---

## A. xs-c++

### A1. Receiver: the per-file and per-directory syscall diet (after the lock split)

**Evidence.** On a fresh copy the receiver makes 19.3 syscalls per file against rsync's 13.5
(real-congress) and 28.1 against 16.5 (small-real); the excess is `close` 4.43 per file vs 1.00,
`openat` 2.70 vs 2.00, `dup` 1.24, `fcntl` 0.98, and one `getegid` and one `ioctl` per directory
(`neo-vpsb/profile/20261021T164107Z/b.xs.*.strace`). Each metadata call also costs 1.5–2× rsync's
kernel time (`mkdirat` 135 vs 63 µs, `renameat` 35 vs 27, `utimensat` 22 vs 13). The receiver
creates files 3.4–4.5× slower than its own `tar | tar` does (K1: real-congress 9.37 s vs 2.77 s;
H1b: small-flat 2.97 s vs 0.65 s), and the lock split alone recovered 0.41 of that on the Mac–mars
link; what remains is per-call cost.

**Mechanism** (`main`): `out_open` → `destination_path` `dup`s the directory fd
(`src/destination.cpp:139`) and `out_finish` closes it (`src/fs.cpp:2151`) although `data()`
already holds a `DestinationDirectory` pin for that directory (`src/remote.cpp:2337-2341`);
`generate` opens the pinned directory a second time to list it (`src/fs.cpp:943` →
`destination.cpp:152`); `reject_name_collisions` runs `destination_rules` for every directory with
≥ 2 entries (`src/fs.cpp:926` → `src/names.cpp:32-98`): `fstatat`, `openat`, `ioctl(FS_IOC_GETFLAGS)`
(Linux) or `fstatfs`+`fgetattrlist` (macOS), `close`, only to learn whether the filesystem
case-folds; on APFS it then ICU-normalises every entry name on every run (`names.cpp:100-131`),
no-ops included. The receiver reader also zero-fills a fresh 1 MiB `payload` per DATA frame and
moves it into the task (`remote.cpp:540`, `:2642`).

**Change.** Pass the pin's fd through `OutFile` (not owned) so `out_open`/`out_finish` neither
`dup` nor `close`; list from the pin fd; cache `destination_rules` per `st_dev` (Linux) or per
mount (macOS) and resolve it once per run for the destination root, re-checking only when a
directory's `st_dev` changes; skip ICU normalisation entirely on case-sensitive, non-normalising
filesystems and on APFS run it only for names that collide after a cheap ASCII fold; reuse the
frame buffer. Target: ≤ 14 syscalls per file on the receiver.

**Experiment.** Build arm against its parent (the merged `main`): real-congress, small-deep,
small-flat, real-psample × fresh, noop × both directions on Mac–mars and neo–freya, 8 blocks,
`durable_s`; plus `strace -c` counts per file before and after. Guardrails: the case-collision and
Unicode differential tests, `-H` and `-X` cells. Size M. Helps every receiver; largest on the Mac.

### A2. Sender: stop waking every worker twice per directory

**Evidence.** Push no-ops burn 5–8× rsync's CPU (E1v2 small-real noop neo→freya 8.4×; the old
H21 figure of 408 s vs 18.8 s), the Pi sending small-deep makes 1.57 M voluntary context switches
against rsync's 20 k (E1v2 rusage), and the sender's profile shows `futex` 2.0–3.8 per file at
107 µs a call (46 s of 126 s kernel time on real-congress; `neo.xs.*.strace`). xs-rs, whose
sender pool wakes one worker per task, uses 0.55–0.70× xs-c++'s CPU on small-deep (NT1021).

**Mechanism.** `Pool::update` is `notify_all` (`src/pool.h:50-55`) and the sender calls it in
`on_need` (`src/remote.cpp:1392`) and in `release` (`:1078`): two thundering-herd wake-ups of all
n workers per directory, most of which find nothing and sleep again (`pool.h:130-148`). The
receiver's pool uses `notify_one` and shows no such cost.

**Change.** `notify_one` on push, or a condition-specific wake (wake only workers waiting on
queue 1 when a NEED adds read tasks; wake a scanner only when `scan_ready` flips). Size S.

**Experiment.** Build arm vs parent with `XSYNC_METRICS` (context switches, CPU): real-congress,
small-deep, small-real × fresh, noop × neo→freya and mac→mars, 8 blocks. Success: CPU on the sender
down by a third on no-ops, no cell slower; the no-op push should then match the pull.

### A3. Delta transfer: parallel matching and a whole-file switch

**Evidence.** A 4 KiB edit in the middle of one 4 GiB file (MM2a, 20 blocks, Mac–mars 10 GbE):
xs-c++ **2.249 [2.163, 2.337]** slower than rsync on push (12.6 s vs 5.6 s) and 2.216 on pull;
xs-rs 1.33/1.22. The same file copied fresh takes xs-c++ 5.6 s, so the delta path is slower than
sending the whole file. On a real project after a 10% change (local-laikav2 update-10pct) xs-c++
is 0.845 [0.792, 0.901] of rsync, so the loss is specific to large files.

**Mechanism.** `DELTA_THRESHOLD` is 1 MiB (`src/delta.h:7`); above it the receiver builds the
basis signature when asked (`src/remote.cpp:1994`, `destination_delta_basis`) and the sender runs
`delta_match_fd` on the one worker that holds the file (`:1543`): a single-threaded rolling match
over 4 GiB at roughly 350 MB/s, with the signature hashed on one thread before it, and the
transfer cannot start until both are done. rsync's single-threaded matcher does the same file in
5.6 s because it overlaps signature generation with the sender's scan and its loop is tighter.

**Change.** (a) Split the match into ranges (the block table is position-independent; give each
worker a 64 MiB range with a one-block overlap and merge the op streams in order); (b) compute the
signature with `pool.parallel` over ranges on the receiver and start sending it before the whole
file is hashed; (c) a rate rule: skip the delta when the measured link rate exceeds the matcher's
rate (above about 2.5 Gb/s a whole-file send is faster, as MM2a shows); (d) profile the inner loop
(weak hash, `std::function` per op) against rsync's. Size L.

**Experiment.** `RW1-delta` is queued on mac-mac (rsync, xs-c++ e104bde5, xs-rs): read it first.
Then arms parent / parallel-match / parallel-match+whole-file-rule on large-solo and large-four
update-1pct, both directions, at 10 GbE and on neo–freya 2.5 GbE (where the delta should win),
plus laikav2 update-10pct as the guardrail; 12 blocks. Success: never slower than min(rsync, `-W`).

### A4. The Mac receiver: path walks, name normalisation, directory tail

**Evidence.** The Mac receiving is the one place rsync wins outright: small-deep fresh
mars→mac 1.748 [1.534, 1.992] and noop 3.655 [2.866, 4.661] (S1); E6b small-deep noop rsync
0.536 [0.495, 0.580]; psample pull noop 1.690 [1.280, 2.232] and update-1pct 1.301 (MA4); in
CM-B1 the psample pull with xs-c++ `-j4` ran 53.8, 54.1, 54.5, 58.3, 104, 276, 301, 570 and 929 s.
With mars itself on macOS, the Mac→mars real-congress fresh copy takes 31.5 s where mars on Linux
took 9.9 s (`os-compare.md`). The Mac's kernel time on a psample no-op was 187 s against rsync's
24 s, and `sample` put three quarters of it in `openat` under `destination_path_impl`.

**Mechanism.** `parent_budget()` returns 0 when the soft `RLIMIT_NOFILE` is below 512
(`src/destination.cpp:28-35`), which it is in a stock macOS session (256), so every
`DestinationDirectory` walks from the root with one `openat` per path component, twice per
directory plus once in `finalize_tree` (psample directories average depth 7.6: about 4.2 M opens
for a no-op). `engine/dest-anchors` fixes the budget. On top of that: ICU normalisation of every
name per run (A1), and `finalize_tree`'s serial tail of 12–40% of wall on deep trees (engine marks:
xfer at 60–67%, finalized at 100% on small-deep freya→mac), which receiver-locks parallelises.

**Change.** Merge anchors and receiver-locks (0.1); then A1's rules/ICU caching; then finish a
directory's times on the worker that completes its last file, by fd, instead of in the final pass
(the xs-rs plan, B7). Size S after 0.1, M with the directory-finish change.

**Experiment.** MA8/MA9/MA10 were queued and never ran; re-queue them on mac-mac against the merged
build: psample noop and update-1pct pull, small-deep and small-flat fresh and noop pull, with and
without `--no-atomic`, 8 blocks. Success: small-deep noop pull at rsync parity (today 1.87× behind),
psample pull ≤ 1.0 and without the 100–900 s tails.

### A5. Receiver worker count, re-swept now that the lock is gone

**Evidence.** The cap at 4 (E6b) was chosen while `output_mu` serialised every create and
publish, so more workers only added contention (T1e: recv4 0.649 on small-real noop). With the
lock gone, xs-rs scales: on the psample no-op pull `-j8` takes 14.5 s, `-j4` 45.4 s and `-j1`
62.1 s (CM-B1), and xs-rs `-j8` is 5.3× rsync where xs-c++ `-j4` is 3.3×. The worker sweep for the
new C++ build (CM-A2) stopped after one sample and has no data.

**Change.** None yet; a per-platform default after the sweep. Size S.

**Experiment.** Re-run CM-A2 for both implementations on the merged build: `-j1`, `-j4`, `-j8`,
`-j16` and `-j8 --no-atomic` on small-deep, small-flat, real-congress, real-psample × fresh, noop ×
both directions on Mac–mars, and the same on neo–freya; 8 blocks. Decision rule: the largest count
that is faster somewhere and slower nowhere, per receiver OS.

### A6. The Pi as a sender of small files: the read path

**Evidence.** From the Pi, receivers get 23–34 k files/s where they can create 78–157 k/s locally
(K1, H1b); into freya's RAM the copy is only 1.17–1.47× faster than onto its NVMe (K2a), so the
sender bounds it. The engine timers show the Pi's four readers 45–78% busy each in the read stage
(summed 175–311%) with the network stage at 3–51% (K1/L1/T1c engine blocks). rsync's sender uses
10.3 syscalls per file against xs's 15.7, with xs adding `fstat` ×2, `fcntl` 1.24 and
`clock_gettime` 1.1 per file (`neo.xs.real-congress.1.strace`).

**Mechanism.** Per small file `read_one` does `open` by full path (`src/remote.cpp:1453`),
`fstat` (`:1455`), `read` into `w.buf` (`:1555`), then `source_unchanged` = `fstat` + a second
full-path `stat` (`src/fs.cpp:246-262`, called at `:1623`), `close`, and a second copy of the bytes
into `w.block` (`:1637`): 6 syscalls, two of them path walks, one memcpy per byte.

**Change.** Keep a directory fd in `SDir` from the walk and `openat` relative to it; replace the
post-read `stat(path)` with `fstatat(dirfd, name)` (same rename-over detection) or drop it when
`fstat` after the read matches the listing; read straight into `w.block` after a reserved header;
remove the per-file clock read unless stage timers are on. Target 3–4 syscalls per file. Size M.

**Experiment.** Build arm vs parent: real-congress, small-flat, small-deep fresh neo→freya and
neo→mars, 8 blocks, with `XSYNC_METRICS` read stage time and `strace -c` on neo. Success: ≥ 10%
on real-congress neo→freya (9.4 s today against a 2.8 s receiver ceiling).

### A7. The Pi as a byte-bound sender: fewer threads only while the link is the limit

**Evidence.** Sending a mixed tree over gigabit the Pi is 3.7% behind rsync, consistently
(E1f 1.037 [1.032, 1.042] over 24 blocks; S0 36 blocks; E8a 5–8% behind for every file size
≥ 16 KiB). One sending worker closes it exactly (T1b send1 0.947 = rsync 0.951; T1h send2 0.979)
and halves the Pi's kernel time, but costs 36–58% on small-flat fresh and 11–61% on no-ops.
`send_streams` does nothing (T1f 0.987–1.002: the contention is xs's workers against ssh on four
cores, 5,020 involuntary switches against 120 with one worker). AES-GCM instead of ChaCha20 gains
1% and cuts the Pi's user CPU from 6.0 to 3.6 s (T1a); on the Mac–mars cable ChaCha20 doubles
xs's large-file time (X1a xs-chacha 1.018 vs xs 0.474 of rsync).

**Mechanism.** Reader workers keep reading ahead into the 48 MiB send queue while the writer is
network-bound; four readers plus the writer plus ssh share four cores.

**Change.** (a) Park readers while the writer reports the transport saturated and the send queue
is above a high-water mark (the classification already exists for the compression cap,
`src/remote.cpp:419-420`, `src/compression.cpp:70-102`): on a sender with ≤ 4 cores leave one
reader running until the queue drains below a low-water mark; (b) when the user gave no `-e` and
the local CPU has AES instructions, add `-c aes128-gcm@openssh.com` to the ssh command. Size S–M.

**Experiment.** Confirmatory, 12 blocks, Holm: mixed-bimodal and mixed-threshold fresh neo→freya
(target: ≤ 1.00 vs rsync), small-flat, small-real, small-deep fresh and noop as guardrails,
both directions; the cipher arm separately on neo–freya and Mac–mars. Guardrail: nothing slower.

### A8. Frame fragmentation across NEEDs, and batched NEEDs (the WAN item)

**Evidence.** Over a real 122 ms path (PB1, neo→vpsb) rsync and xs are level on fresh copies
(real-congress 118.5 vs 128.1 s; small-real 118.9 vs 115.0 with xs tailing to 238 s) while xs wins
no-ops 3–4×; on lab2's 11 ms link rsync is 1.10–1.46× faster on two fresh cells (2–3 blocks,
unproven, not reproduced at home with netem). xs-rs's biggest lab2 gain came from keeping a partial
DATA block across NEEDs instead of flushing one frame per NEED (about 2,500 frames for 20 MiB of
changed data: PR #31, congress update-10pct 1.193 → 0.871 of xs-c++) plus compressing without `-z`.
The C++ sender has the same flush.

**Mechanism.** The receiver sends one NEED per directory immediately, never batched, even for
n = 0 (`src/remote.cpp:2200-2253`); each is its own `write(2)` and ssh record under light load. On
the sender a worker that goes idle between NEEDs flushes whatever block it holds
(`on_idle`, `:1787-1791`), so sparse updates and slow links produce many small DATA frames, each
with its own XXH3, sample pass, `send` and receiver task. A pull cannot start the remote scan until
1.5 RTT because the client sends F_DEST only after the hello reply (`:2697-2701`, `:1746`).

**Change.** (a) Sender: keep the partial block across NEEDs; flush on a short idle timer (~2 ms)
or when no NEED is outstanding; (b) receiver: batch NEEDs generated within ~1 ms or up to N
directories into one frame (a new feature bit); (c) send F_DEST with the hello on pulls;
(d) the EXA A5 idea, an implied NEED for directories the destination lacks, behind a feature bit.
Size M (a, c), M–L (b, d).

**Experiment.** Frame counts from the wire proxy or `XSYNC_METRICS`; update-10pct and fresh
real-congress and laikav2 on neo→vpsb (PB1 re-run now that the verify bug d5c314eb is fixed),
neo→mars with netem 11 and 40 ms, and mac-mac as the no-regression guard; 8 blocks.

### A9. Compression defaults and the policy's first steps

**Evidence.** `-z` is 21–50% faster on compressible trees at gigabit (E3b-confirm mixed-bimodal
0.773 [0.768, 0.779], small-real 0.505 from the Pi) and free on incompressible large files
(N1g 0.999 [0.997, 1.001]), but costs 3.5–5.4% on small-opaque both ways and 5% on small-flat
from the Pi; fixed level 1 beats the adaptive start at level 3 by 8% when the Pi sends small-flat
(T2a/T2b 0.919/0.918); level 3 collapses on the Pi (Z3 2.174: 160.7 s); the Mac cannot compress
faster than ~4.4 Gb/s (Z5 z2/z3 slower than z1) while mars at level 3 delivers 12.9 Gb/s logical.
results.md's T7 action item (adaptive `-z` by default) is still open; `e104bde5` on `experimental`
("compress a push without -z while the link is slower than compression") is unraced; xs-rs starts
at level 1 and caps automatic compression at 3 (`[compress]`).

**Mechanism.** Level starts at 3 until 256 KiB and 1 ms (`src/compression.cpp:126-134`);
`RawFileBlock` flushes the block on every raw/non-raw transition (`src/remote.cpp:1423-1434`), so a
directory alternating `.jpg`/`.json` sends one frame per file, which is half of the small-opaque
cost; the worthwhile sample compresses four 2 KiB regions per block (`compression.cpp:136-145`).

**Change.** Automatic compression on by default (the e104bde5 rule), starting at level 1 when the
link rate is unknown; a per-record raw flag instead of flushing on transitions; levels 2–3 only
when the sender has more than 8 cores and the link exceeds 5 Gb/s. Size M.

**Experiment.** RW1–RW6 are queued with e104bde5: read them. Then a confirmatory E3b-style matrix
plus small-opaque and Z5's cells, 12 blocks, adoption rule 5.8, with the Pi, the Mac and mars each
as sender.

### A10. Eager writeback on Linux receivers

**Evidence.** On the Pi copying psample to the T5, eager writeback (`sync_file_range` as files
close, then one `syncfs`) is **0.597 [0.552, 0.646]** to durable (LC3-durable-confirm, 12 blocks)
and beats rsync with the same policy (LC9 0.771 [0.764, 0.779]); on mars's NVMe P2b showed 1.15;
on the hard drive it was inconclusive (P3b 0.85–1.00). `--no-atomic` on top adds nothing
(LC11 0.993).

**Change.** Default on for Linux destinations that are not tmpfs, with `--no-eager`; dirty-byte
threshold from `vm.dirty_bytes`. Size S (the helper arm's logic moves into the engine).

**Experiment.** Over the network: neo→freya 2.5 GbE small-flat, real-congress, mixed-bimodal,
psample fresh, `durable_s`, 8 blocks; the HDD specs H1–H5 that never ran; adoption rule.

### A11. Structured output: one source path per directory, batched OUTPUT frames

**Evidence.** `-v` costs 8–47% on small files (E3g small-real fresh neo→freya 1.473
[1.206, 1.801]) and `--progress=json` is the mode the app uses.

**Mechanism.** With `-v`/`-i`/json the DIR body carries the absolute source path of every entry
(`src/remote.cpp:1264-1267`, a `std::string` per entry on both ends at `:2117`), and every file
sends its own F_OUTPUT frame through `Conn::send` (`:804-811`).

**Change.** Send the directory's source path once in the DIR header and join on the receiver;
coalesce OUTPUT events into one frame per block or per 10 ms. Size S.

**Experiment.** E3g repeated with `--progress=json` and `-i`, small-real and small-deep fresh, 8 blocks.

### A12. Transport writer: larger blocking writes (measure on the WAN, not the LAN)

**Evidence.** The sender writes ≤ 64 KiB pieces into a non-blocking pipe with `poll` on EAGAIN
(135 k writes for 1.33 GiB, 31% failing; `ppoll` 0.75 per file costing 34 s of kernel time over
122 ms in PB1). On the LAN `pipe_size`/`write_chunk` changed nothing (T1b 0.990–1.007), so this is a
WAN and weak-sender item (EXC C3).

**Mechanism.** `src/remote.cpp:368-376` (the limiter chops writes to `write_chunk`; EAGAIN → poll).

**Change.** Blocking 1 MiB writes from the writer thread (it is the only writer), `TCP_NOTSENT_LOWAT`
on the TCP transport branch. Size S. **Experiment.** neo→vpsb and netem 40 ms, mixed and large
corpora, 8 blocks; `strace -c` write/ppoll counts.

### A13. Memory and the listing window

**Evidence.** RSS 8–10× rsync's (115–145 MB vs 14 MB on fresh mixed trees, E1v2); the receiver keeps
every directory record until exit (F-09, partial). Not a wall-time item on the home hosts, but lab2's
VPSes have 2 GB and page cache competes with the copy. Size M; measure with `XSYNC_METRICS` RSS on
lab2's link before building.

### A14. Diagnostics worth one session, not a build

- **K1 small-deep neo→freya xs-z-best 2.208 [1.140, 4.273]** slower than xs-z while every other
  run finds the receiver cap neutral; its engine block shows the receiver's four writers at 285%.
  One re-run with metrics decides whether it was the drive.
- **Mac-as-sender bimodality at 10 GbE** (X5 12.7 s vs X6 28.3 s for the same cell; G0 10.6–10.9 s vs
  G1 7.5–7.8 s): the Mac's load average was 75–200 during X6. A load gate on the Mac runner and a
  repeat of X5 settle whether there is an engine problem at all.
- **mars's `-aH` no-op pull asymmetry** (E3d: `-aH` 20% slower on small-flat no-ops, 21% faster on
  small-real noop neo→freya) is unexplained.

---

## B. xs-rs

The port is ahead of the pre-fix xs-c++ on every fresh small-tree cell at home (NT1021: 0.41–0.58
of xs-c++'s time), uses rsync's CPU on no-ops (CM-B1), and leads lab2's scoreboard 5–2 after PRs
#18–#32. Its measured losses are large files and updates. File:line are into
`~/xsyncv4-auto/chain-rs/rs/` unless marked `[compress]` (`~/projects/xsyncv4-rs-compress/rs/`).

### B1. Bound the two unbounded large-file pipes

**Evidence.** One 4 GiB file fresh: xs-rs 1.451 slower than xs-c++ on push (8.18 vs 5.63 s) and the
sender's RSS 442× rsync's (MM2a, 20 blocks). RSS on small trees is 2× xs-c++'s (163–187 vs
78–98 MB on congress; 1.0–1.16 GB vs 0.59 GB on psample).

**Mechanism.** `read_ranges` sends 4 MiB zeroed `Vec`s over an unbounded `mpsc` to the emitting
worker (`xs-rs/src/parallel.rs:92`, `:117`), which blocks on the 48 MiB outbox while the readers
pull the whole file into memory; the receiver's `WritePool` job channel is unbounded
(`parallel.rs:189-206`) and the 16 MiB lanes charge is released before the `pwrite` completes
(`transfer/receiver.rs:269-273`).

**Change.** `sync_channel(jobs)` for ranges, or read each range straight into the block in order;
`submit` blocks past a few MiB; release the charge after the write. Size S.
**Experiment.** large-solo and large-four fresh both ways on mac-mac, RSS as a guardrail, 12 blocks.

### B2. Large files: write on the decoding worker, publish by directory fd

**Mechanism.** `WritePool::new(1)` by default (`receiver.rs:321-328`): one `pwrite` thread fed
through a channel; `finish_infile` always `ftruncate`s and `fchmod`s and sets times and renames by
path (`file.rs:311-339`); `create_temp` opens by path (`:268-278`); on the sender `send_large`
copies every MiB from its buffer into the block (`transfer.rs:910-919`).

**Change.** `pwrite` from the frame on the worker that decoded it; `openat`/`futimens`/`renameat`
against the `DestDir` fd as `write_whole` already does; skip `ftruncate` when the file is complete;
read directly into the block after the record prefix. Size M. **Experiment.** as B1, plus
large-text and mixed-threshold.

### B3. The update path on real trees

**Evidence.** local-laikav2 update-10pct: xs-rs **1.170 [1.116, 1.227]** slower than rsync on push
and 1.134 on pull while xs-c++ is 0.845/0.851 (MM2b, 18 blocks); large-solo update-1pct xs-rs
takes 7.45 s against its own fresh 8.18 s, so the delta step is not shortening the transfer much.

**Mechanism (to confirm).** `request_signature` blocks the requesting worker for a round trip per
delta file (`transfer.rs:805-812`); laikav2 has 10% of its files above the 1 MiB delta threshold,
each a blocked worker and a serial signature on the receiver's reader thread (`receiver.rs:407-410`,
`receiver/data.rs:145-186`).

**Experiment first.** Count DELTA_REQUEST frames and compare `-W` against default on
local-laikav2 and large-solo update cells (RW1-delta is queued with xs-rs); then pipeline signature
requests (issue them when the NEED arrives, not when the worker reaches the file) and compute
signatures on a worker. Size M.

### B4. DATA frames: stop serialising decoding across workers

**Evidence.** The receiver's CPU on small-flat fresh is 1.26–1.52× xs-c++'s (NT1021).

**Mechanism.** `data_job` takes `r.data`, `r.table`, `r.streams` and `r.ids` and holds all four
across the whole frame (`receiver/data.rs:58-66`), so record decoding runs on one worker at a time;
per WHOLE record it clones an `EntryMeta` with four `Vec`s plus name, path, event and code strings
(`:215-274`): about 12 allocations per small file.

**Change.** `Arc<RecvDir>` with interior mutability for `need`; resolve a record to (dir, index,
byte range) and build output events only when output is negotiated. Size M.
**Experiment.** small-flat, small-deep, real-congress fresh both ways, CPU as a secondary metric.

### B5. Sender: open relative to a directory fd, read the known size once

**Mechanism.** `File::open(&entry.path)` by full path and `read_to_end` (`transfer.rs:1006`):
`openat` (full walk), `fstat`, `read`, `read` returning 0, `close`. **Change.** Keep the directory
fd in `SentDir`/`WalkTask`, `openat(dirfd, name)`, one `read` of `size` bytes into the block's
tail. 5 syscalls and a path walk become 3 and none. Size S.

### B6. One open per destination directory, from its parent's fd, for everything

**Mechanism.** `DestDir::open` by path + `fstat` (`file.rs:236-253`), a second open to list
(`:450`, `:487`), `mkdir`/`chmod`/`utimensat`/`symlink` by path (`file.rs:426-443`,
`receiver/dir.rs:338-345`, `:373-391`), the final pass by path (`receiver.rs:505-529`). congress
has 52,593 directories; psample 547,983. **Change.** `openat(parent_fd)` once, list from that fd,
`mkdirat`, `symlinkat`, `utimensat(dirfd, name)`. Size M.

### B7. Finish directories on the workers as their last file lands

**Mechanism.** The final pass is serial on the reader after DATA_END (`receiver.rs:505-529`); on a
fresh copy every directory needs its mtime set. `RecvDir::received` (`receiver/dir.rs:179-184`)
already knows when a directory's last needed file is in. **Change.** `futimens`/`fchmod` the open fd
there; leave only directories with pending subdirectories for the end (track a child count). This is
what the C++ A2 change bought on small-deep (1.3–1.45 s of a ~5 s run). Size S–M.

### B8. Writer and reader plumbing

`write_vectored([header, payload])` instead of two `write_all`s per frame and a ~1 ms coalescing
delay instead of flush-when-empty (`transfer.rs:245-250`, `:378-380`); reuse frame buffers instead
of a zeroed `vec![0u8; len]` per frame (`xs-wire/src/frame.rs:85`); decode DIR bodies without
`unpack_body`'s `to_vec` of uncompressed payloads (`protocol.rs:528-531`); parse DIRs on a worker;
drop the `poll` before every `read` (`main.rs:204-215`: two syscalls per 64 KiB pipe read). Size S each.

### B9. Memory: a listing window and lighter entries

`SourceEntry` stores the path three times (`scan.rs:101-116`); `RecvDir` keeps every entry's four
`Vec`s and `existing` until DONE (`receiver/dir.rs:161-175`). Free a directory's entries when its
`need` empties; derive `output_source`/`filter_source` only when negotiated. Target: RSS at or below
xs-c++'s. Size M. Matters on lab2's 2 GB hosts.

### B10. Lock and wake-up churn

`failed`/`failure()` mutexes read per frame and per job → atomics (`transfer.rs:614`,
`receiver.rs:226-228`, `:458`); `settled.notify_all()` after every job (`receiver.rs:274`) only when
the reader waits; batch the per-NEED `update_work` notifies (`transfer.rs:1179-1182`, `:533-553`).
Size S.

### B11. Compression policy: race what is already written

`Transport::Queued` is hard-coded (`transfer.rs:258`), so the cap machinery copied from
`compression.cpp` never engages; the automatic level started at 3 for the first 4 MiB even at
10 GbE (fixed to 1 in `[compress]`); the unmerged `07d9127a` (level from measured CPU capacity,
sender default 8 workers) is unraced. **Experiment.** Race `07d9127a` against `e671c84a` on
mac-mac and lab2's link: real-congress, mixed-bimodal, large-text fresh and update, 8 blocks.

### B12. Feature gaps that distort comparisons

`--no-atomic` is parsed but there is no non-atomic path; no `--delete`, `--link-dest`, `-W` cells
can be raced; `--sparse`, ACLs on macOS, the app bridge are absent. Not speed items, but RW2/RW5/RW6
sit out xs-rs because of them.

---

## C. Measurement work that gates the ranking

| ID | What | Why |
|---|---|---|
| C1 | Re-baseline the contest on the merged C++ (0.2) | 8 of 22 cells raced a pre-fix build; the 16–4 score is stale |
| C2 | Re-run CM-A2 (worker sweep) for both implementations | stopped after one sample; decides A5 and the xs-rs default |
| C3 | Re-run lab2's two stale cells (real-projects fresh and noop at xs-rs `3b891bf5`, 2 blocks) | they are the only lab2 cells xs-rs "loses" and predate PRs #18–#32 |
| C4 | Re-run PB1 (neo→vpsb, 122 ms) now that `d5c314eb` fixes the verify bug | the one link where rsync equals xs on fresh copies; A8's target |
| C5 | Use `durable_s` as the primary metric on macmars | MA6 large-text: wall 7.8 s, durable 15.2 s; the published 0.393 is 0.52 to durable |
| C6 | Run the specs that have no data: H1–H5 (HDD), G2b (ZFS writes), MA7/MA8/MA9/MA10 (APFS pulls), MN1 | ZFS write tuning, APFS recovery and the Mac–neo psample questions are unanswered |
| C7 | A load gate on the Mac runner | X6 and G0/G1 controls differ by 30–120% between runs with the Mac loaded |
| C8 | Record user/system CPU separately per end in the sample schema | the strace work had to be done by hand to see that xs's excess is kernel time |

---

## D. Measured nulls: do not retry without a new mechanism

- `pipe_size` 1 MiB and `write_chunk` 256 KiB/1 MiB on the LAN: 0.990–1.007 (T1b); at 10 GbE 0.98–1.02 (X6).
- `send_streams` 1/2/8: 0.987–1.048 (T1f, G1).
- `scan_workers`, `listing_window`, `read_batch_*`, `q1_soft_*`: all inconclusive or equivalent (E4bd, E4b2, D1, D3, G3).
- `send_queue`/`recv_queue` ×0.25/×4/256 MiB: 0.95–1.08 (E4b, G1, X2); 192 MiB costs 2.4–3.5× RSS.
- `block_target` 256 KiB–4 MiB and `small_max` 64 KiB–2 MiB without `-z`: equivalent (E4a2); with `-z`, 4 MiB blocks and 64 KiB small_max are 12–17% slower (E4a).
- zstd fast levels −1/−5/−20: 1.12–2.19 slower than level 1 (Z4); rsync `--zc=lz4` 3.5–5.2× slower than xs-z1.
- `--no-atomic` and the receiver cap on a hard drive: 11–36% slower than default (P3b).
- Eager writeback on the hard drive: 0.85–1.00, inconclusive (P3b).
- The source-guard fix for time: 301 → 306 s (strace.md), LC6 no effect.
- lab2's conditions reproduced at home (netem 11 ms + 2-CPU cap): rsync still 1.29–1.40× slower (L2R1/L2R2/L2R7).
- "Compression for slow links" (C5, negative levels) raced at 10 GbE: 1.001 (CL-C5). Race it on lab2's link or not at all.
- tar pipes over ssh: 2–8× slower than xs-best (P1).
- From the old project, confirmed not to help: `splice`, `MSG_ZEROCOPY`, `sendfile`, io_uring (~4%), `fallocate`, compressing metadata frames, a dedicated writer thread per worker.

---

## E. Decisions needed

1. Merge order and the new baseline revision (0.1): all four branches at once, or receiver-locks
   and anchors first and the defaults after A5's sweep.
2. Automatic compression by default (A9) with level 1 as the start: yes, once RW1–RW6 are in.
3. Eager writeback as the Linux default (A10): yes if the network cells confirm it; needs the HDD runs.
4. A default ssh cipher when the user gives no `-e` (A7b): it changes the user's ssh command line.
5. Whether xs-rs's wins on fresh small trees should be back-ported to C++ or whether the C++ engine
   is kept only until xs-rs covers its feature gaps (B12): this decides how much of section A is
   worth building.
