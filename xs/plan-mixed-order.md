# Mixed workloads at 10 GbE: does sending large files first help?

A benchmark plan for one question about xs-rs. In a tree of many small files and a few large ones,
would it be faster to send the large files first? Or does the copy already overlap the two, or
lose time because large files slow the small ones down?

Drafted 2026-12-09. Nothing here has been run yet.

## The question and what decides it

Small files are limited by per-file work: creates, attributes and directory listings. Large files
are limited by bytes: the link, ssh's cipher and the disks. A copy that keeps both busy at once
takes about as long as the slower part. A copy that runs one after the other takes the sum.

- Sending all the large files first, then the small ones, *is* "one after the other". It can win
  only if the two parts fight over something they share, such as spinning disks seeking between
  large sequential reads and small ones, or one CPU.
- Starting the large files early, so that none is left running alone at the end, is a different
  idea. It is about the tail of the copy, not the order of the bulk.

So the plan measures each part alone, the mixed copy, and the three orders a user could force by
hand. From those times:

| Name | Formula | Meaning |
|---|---|---|
| `T_s`, `T_l` | small part alone, large part alone | the two ceilings |
| `T_mix` | one xs-rs run of the whole tree | what users get today |
| overlap | `(T_s + T_l − T_mix) / min(T_s, T_l)` | 1 is perfect overlap, 0 is fully serial |
| large-first | `T_l` then `T_s`, two runs back to back | the user's idea |
| concurrent | the two parts as two xs-rs runs started together | the best overlap available without changing the engine: separate ssh streams, separate queues |

How to read the result:

- **Large-first beats `T_mix`.** The idea pays. Find out what the two parts fight over.
- **Concurrent beats `T_mix` clearly.** One xs-rs process loses overlap that two processes keep.
  The engine is the problem. Candidates, from the code:
  - one first-in-first-out writer queue of 48 MiB for listings and data (`transfer/outbox.rs`);
  - the receiver's `WRITES_FIRST` (4 MiB), past which every receiver worker writes data and none
    compares listings (`transfer/receiver.rs`);
  - large files read by one worker each, in walk order (`transfer/sender.rs`).
- **`T_mix` ≈ max(`T_s`, `T_l`).** xs-rs already overlaps the parts, and no reordering can help.
  Close `MX1` in [backlog.md](backlog.md) (the "Mixed" row of the optimize backlog's §8) with that answer.

## The machines (checked 2026-12-09)

| | MacBook Pro (`mbp`) | apollo (was mars) |
|---|---|---|
| CPU | Apple M1 Max, 8 performance + 2 efficiency cores | AMD Ryzen 9 7900X, 12 cores / 24 threads |
| Memory | 64 GB | 32 GB |
| Benchmark disk | internal SSD, APFS, 1.8 TB free | Kingston NV3 1 TB NVMe, ext4, 523 GB free |
| 10 GbE port | OWC Thunderbolt 10G adapter, `en4`, 192.168.2.1/24 | TP-Link TX401 (Aquantia, `atlantic`), `enp20s0`, the one member of bond `mac10g`, 192.168.2.3/24 |
| Reached by the lab | 192.168.1.84 (Wi-Fi) | 192.168.1.95 (Wi-Fi), which the Mac reaches too; freya's own 10G link to it (192.168.3.1) is freya's alone |
| Rust | 1.99.1, with rustup | 1.99.1 from the Arch package, no rustup |
| xs-rs installed | none | `~/.local/bin/xs-rs` 53a2668ff8db, **xdis's worker copy: do not replace** |

The link:
- Cabled 2026-12-09 to the TX401, not the X540 port the old `mac-mars-10g` link used. 10GBASE-T,
  full duplex at both ends, MTU 9000 at both ends.
- A full 8972-byte don't-fragment ping goes apollo → Mac and back. The Mac's own `ping` cannot send
  more than 8192 bytes (`net.inet.raw.maxdgram`), so test jumbo frames from apollo.
- The Mac logs in to apollo with its default key (`~/.ssh/id_ed25519`).
  `~/.ssh/id_ed25519_xsbench`, which the old lab config names, is no longer on the Mac.
- apollo has passwordless sudo, and the lab's root helper is installed at
  `/usr/local/sbin/xsbench-helper`.

Two cautions:
- **apollo runs xdis's comics-avif job.** On 2026-12-09 every core was busy with `avifenc` (load
  25.7). Nothing in this plan runs until that job is finished: it would slow the job and make
  every number meaningless. Step 1 checks that apollo is idle.
- **The Kingston NV3 is a QLC drive without DRAM.** Writes are fast until its SLC cache fills and
  then fall to a fraction. Step 2 measures where that happens. Each sample must write less than
  that, and the drive must have time to recover between samples. Otherwise the large part
  measures the drive, not xs-rs.

## Steps

### 0. Wait for apollo

Wait until the comics-avif run has ended, there are no `avifenc` processes, and the load is under
1. Install the new xdis and xs-rs on the hosts (the standing item from E2) first if it is due:
this benchmark uses its own binaries, so that does not change anything here.

### 1. The link's own ceilings

On a quiet apollo:
- `iperf3`, 30 s each way, with one stream and with four (both machines have it).
- One ssh stream at the cipher xs-rs negotiates:
  `dd if=/dev/zero bs=1M count=20000 | ssh 192.168.2.3 'cat > /dev/null'`, both ways. One
  stream is what one xs-rs run gets, so this caps `T_l`.
- Look at `xs-rs -v` to see which cipher it negotiates.
- Record the results in the plan's results file (step 7).

If one ssh stream is well under the link, the large part is limited by the cipher. That also
means two concurrent runs (two ssh streams) will look better for a reason that has nothing to do
with scheduling. Then add a concurrent arm in which both parts go through one ssh connection
(`ControlMaster`), to tell the two apart.

### 2. The disks' own ceilings

- apollo: `fio` sequential write of 64 GiB in 1 MiB blocks with `--direct=1`, logging bandwidth
  every second. The point where it drops is the SLC cache size, and the rate after it is the
  floor. Then time how long an idle drive takes to recover: repeat after 1, 5 and 15 minutes.
- Both machines: the lab's `probe.py storage` write test, as for every other host.
- Small files: a local `xs-rs -a` copy of the small part, on each machine, into an empty folder on
  the same disk. That gives each receiver's create rate without the network.

### 3. The harness: xs-rs and the new link

**Done 2026-12-09** (uncommitted), as described below, with these differences:
- apollo is reached at 192.168.1.95, not 192.168.3.1: the agent runs on the Mac, which cannot reach
  freya's own link to apollo. The timed transfers use the link's 192.168.2.x addresses.
- `mac10g` is a bond, not a bridge, and reports its member's 10000 Mb/s itself, so preflight needed
  no change for it. It did need to accept a Mac reached over SSH: the Mac was the controller until
  now. `plan.py` starts the agent on a Mac with `nohup caffeinate -i`, since macOS has no `setsid`.
- `preflight.py --link mac-apollo-10g` passes.
- xs-rs is built with `stage.py build --engine xs-rs --rev REV --on mac` and staged with
  `stage.py push --engine xs-rs --rev REV --host mac --host apollo` (README).

Before this, the lab (`benchmarks/lab`) built and staged only the C++ `xs`. It needed:

1. **An `xs-rs` tool.**
   - `stage.py` builds `xs-rs` from a commit, never the working tree. For apollo, build on
     freya, which has the same architecture and glibc (2.44); apollo's 1.99.1 compiler is older
     than the workspace's pinned 1.100.1. For the Mac, build on the Mac with rustup's 1.100.1.
     Both link the system xxhash and zstd, which both machines have.
   - Stage it as `ROOT/bin/xs-rs-<rev12>`, never `~/.local/bin`.
   - `check` rejects a binary whose `--version` is `-dirty` or another revision.
   - `agent.py` passes `--stats --no-fallback --progress=never` for it, and its
     `--progress=json` events go to the sample's folder when the arm asks for a timeline (step 6).
2. **Arms with two parts.**
   - `parts = ["large", "small"]`, with `mode = "serial"` (one after the other, in that order) or
     `mode = "concurrent"` (started together).
   - The sample's time runs from the first start to the last exit, and both parts' own times are
     recorded too.
   - Both parts land in the same destination, which verifies against the whole corpus.
3. **hosts.toml.**
   - A `[hosts.apollo]` entry: `ssh = "sanjee@192.168.3.1"` from the controller,
     `hostname = "apollo"`, root `/home/sanjee/benchmarks/xs/lab` (ext4), `helper = true`.
   - Update `[hosts.mac]`: `ssh = "sanjee@192.168.1.84"`; `hostname` is now `mbp`.
   - A `[links.mac-apollo-10g]` entry:
     - addresses: `mac = "192.168.2.1"`, `apollo = "192.168.2.3"`;
     - `initiator = "mac"` and `driver = "mac"`, as before;
     - results `macapollo`.
   - Retire `mac-mars-10g`.
4. **Preflight on a bridge.**
   - apollo's address is on the bridge `mac10g`, which reports no speed or medium.
   - Either `preflight.py` follows a bridge to its one carrying member (`enp20s0`, 10000 Mb/s),
     or the link names `enp20s0` and preflight accepts the address on its bridge.
   - Run `preflight.py --link mac-apollo-10g` until it prints `preflight passed`.

### 4. Corpora

The parts must be byte-identical subsets of the mixed tree. As built, the parts are generated and
the mixed trees are made of them by hard links (`corpus.py`'s `UNIONS`), which costs no space and
means reading one warms the other. All are pinned by manifest digest in `corpora.json`.

| Corpus | Contents | Size |
|---|---|---|
| `small-deep` (existing) | 100,000 files (median 1 KiB), six top-level folders `d0`–`d5`, six levels deep | 0.32 GB |
| `split-large` | six 1 GiB incompressible files, each in a top-level folder of its own (`d0x`–`d5x`, walked right after `d0`–`d5`) | 6.4 GB |
| `split-large-late` | the same six files in `zz-late/`, which xs-rs's name-ordered walk reaches last | 6.4 GB |
| `split-mixed` | `small-deep` and `split-large` | 6.8 GB |
| `split-mixed-late` | `small-deep` and `split-large-late` | 6.8 GB |

The large files sit beside small-deep's folders, not inside them, so the two runs of a two-part arm
never write into the same folder. `corpus.py generate split-mixed --root ROOT` makes any missing
part first.

The sizes aim for `T_s` ≈ `T_l`, where the overlap effect is largest and easiest to see. At about
1 GB/s, 6 GiB takes about 6 s. 100,000 files at the Mac's and apollo's create rates should take
roughly 4–10 s. Step 2's numbers set the final count: choose it so that the two times are within
a factor of 1.5.

6.8 GB per sample should stay well inside a 1 TB QLC drive's SLC cache, if step 2 confirms it.

### 5. Experiment MX1: screening

`benchmarks/experiments/MX1-mixed-order.toml`

| Arm | What it runs |
|---|---|
| `mix` (control) | `xs-rs -a`, the whole `split-mixed` tree in one run |
| `large-first` | `xs-rs -a` of the large part, then of `small-deep`, into one destination |
| `small-first` | the reverse |
| `concurrent` | both parts at once, as two runs |
| `mix-j8` | `xs-rs -a -j8`, the whole tree in one run |
| `rsync` | `rsync -a`, the whole tree, for reference |

About `mix-j8`: an explicit `-j` lets xs-rs split a lone large file into parallel ranges. Only
when the file is the only large one its directory asks for, which holds in `split-mixed` (one per
folder) and not in `split-mixed-late`.

The matrix:
- corpus: `split-mixed` and `split-mixed-late`
  (their parts, `small-deep` and `split-large` or `split-large-late`, are what the two-part arms copy);
- direction: `mac>apollo` and `apollo>mac`;
- scenario: `fresh`; cache: `warm`;
- client: the initiator.

Settings:
- Primary metric: `durable_s` (the copy plus a `sync` of the destination). Disk caches flatter the
  large part otherwise.
- `blocks = 4`, `delta = 0.05`, `verify = "first-last"`.

Run time: 6 arms × 4 cells × 4 blocks = 96 samples of roughly 10–20 s. With the harness's waits
for idle, cool hosts and the drive's recovery between samples, that is about 2–3 hours. Each
receiver takes about 325 GB over the run (2 cells × 4 blocks × 6 arms × 6.8 GB); with
`cleanup = "eager"` no more than one copy is on a drive at a time.

Each block also records `T_s` and `T_l` from the two-part arms' own part times, so the overlap
score comes out of the same samples.

### 6. Experiment MX2: a timeline (only if MX1 shows lost overlap)

One block each of `mix` and `concurrent` on `split-mixed`, both directions, with:
- xs-rs's `--progress=json` events, about 4 a second, which give files done and bytes done over
  time;
- `probe.py sample` on both hosts, once a second: CPU per core, disk throughput, the NIC's bytes.

Plot files per second and bytes per second over time for both arms. If large files starve small
ones, the `mix` run's files-per-second falls while large-file bytes flow, and `concurrent`'s does
not. That points at which of the three suspects in "The question" to fix first, and each fix then
gets its own experiment against `concurrent` as the target.

### 7. Results

- Records go to `benchmarks/results/lab/macapollo/` as usual.
- Steps 1–2 go to `benchmarks/results/lab/macapollo/ceilings-2026-12.md`.
- MX1's report says which of the three readings in "The question" it supports, with the overlap
  score per cell.
- Add the answer to `MX1` in [backlog.md](backlog.md).

## Not in scope

- Spinning disks. If the real use is a raidz2 or other HDD source, the answer may differ. Repeat
  MX1 with apollo's end on a hard drive, if one is added, rather than assuming.
- `--direct` (xs-rs's own AES-GCM TCP streams). It would change step 1's cipher ceiling. Add it as
  an arm only if step 1 shows ssh is the ceiling.
- Changing the engine. This plan only measures. Any fix comes after MX1 and MX2 say what binds.
