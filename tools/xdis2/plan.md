# xdis, rebuilt: queues, one fleet, one monitor

This is the plan for a greenfield xdis. It keeps what the current tool proved and replaces how it
is put together. The new tool has three jobs:

1. **Queues.** Several named queues of encodes, added to with `xdis add`, kept by **xq**.
2. **One fleet.** Every queue shares the same machines (main, workstation1, workstation2) through one
   scheduler, instead of each job bringing its own workers.
3. **One monitor.** A full-screen live view of the queues, the encodes and the machines, as good
   as today's, with nothing hardcoded.

The first workloads are AV1 encodes of A Documentary, An Old Documentary and other TV shows.

The plan is written so that an agent with no prior context can implement it. Read §1 to §4 before
starting any epic. Every story has acceptance criteria (AC). A story is done only when they pass.

Working names: the folder is `xdis2/` and the development binary is `xdis2`, so that the running
`xdis` is never replaced by accident. At cutover (G9.4) the binary becomes `xdis`. In this file,
`xdis` means the new tool and **legacy xdis** means the code in `../xdis/`.

---

## 1. Review: what exists (2026-12-11)

### 1.1 What is running now

- xq job 1, "A Documentary E02–E10", runs `xdis video run --snapshot …/video-E1lb8K.json`.
  E01 to E04 are published. E05 is encoding at about 85 fps across the fleet, three chunks per
  machine. E06 is being staged and indexed as lookahead.
- The source is 1080i AVC with DTS-HD MA 5.1. The output is 1080p59.94 AV1 (QTGMC, SVT-AV1
  CRF 23, preset 4, `lp=3`), Opus 5.1 at 512 kb/s, and PGS subtitles turned into SRT by Tesseract.
- The machines:

| Name | What it is | Role today |
|---|---|---|
| `main` | This box. Ryzen 9 7950X (16C/32T), 61 GB, CachyOS, ZFS `tank` at `/media/library` | Coordinator, holds the library, encodes |
| `workstation1` | Ryzen 9 7900X (12C/24T), 30 GB, Arch, NVMe scratch | Encodes, and shows the monitor on its screen |
| `workstation2` | A Windows machine, reached as an Arch WSL2 guest over ssh (`workstation2`; `workstation2-windows` is the host) | Encodes. WSL memory is limited and watched. Its owner's limit in `../xdis/plan-windows.md` was half the CPU |

### 1.2 How legacy xdis is put together

Legacy xdis is three systems in one binary, plus a fourth outside it.

| Part | Where | State | Workers |
|---|---|---|---|
| `xdis run`, `xd` (comics, per-file commands) | Rust, `xdis-*` crates | SQLite ledger `xdis.db` | `xdis worker --stdio`, NDJSON over ssh, xs-engine for bytes, leases, fingerprints |
| `xdis av1`, `xdis ladder` (scenes, target quality, HDR, ladders) | Rust, `src/av1*` | Cache under `OUTPUT/.xdis/av1`, probes in the ledger | Plain `ssh host ffmpeg`, its own slots |
| `xdis video`, `xdis queue` (recipes, QTGMC, OCR; **what is running**) | 620 lines of Rust around 1,300 lines of embedded Python (`runner.py`, `worker.py`) | JSON files under `OUTPUT/.xdis/video/` | `ssh host python3 worker.py`, rsync or xs |
| The monitor and helpers | About 25 scripts in `~/.local/share/xdis-war/` and `~/.local/state/xcalibur/xdis/` | JSON files pushed to workstation1 over ssh | n/a |

### 1.3 What works and must be kept

These are proven on real encodes. The new tool carries each one over (§6, G6 and G7).

- **Frame-exact chunks from an indexed source.** BestSource indexes the whole file once per
  worker. VapourSynth opens the complete clip and trims afterwards, so QTGMC sees the frames on
  both sides of a chunk boundary. Chunks are fixed frame ranges (100 s by default). No stream-copy
  splitting, and no seams.
- **Checks at every step.** Each chunk is checked for codec, pixel format, exact packet count,
  zero start and frame rate. The mux is checked for frame count, rate, track counts and chapter
  times. The source's identity (device, inode, size, mtime) is rechecked before publishing.
  Nothing is overwritten. A receipt marks a published file.
- **The same FFmpeg version on every machine**, checked before work is handed out.
- **Memory-aware starts.** A chunk starts only when the machine has its `min_free_mib`, plus a
  reservation for the chunk (3,500 MiB with QTGMC, 1,600 without), plus reservations for chunks
  started in the last 6 seconds.
- **Lookahead.** The next episode is staged, indexed and OCRed while the current one encodes, and
  spare slots start encoding it. Mux of one episode overlaps encoding of the next.
- **Live slot targets** per machine, changed while a run is going. Zero drains a machine.
- **Track policy per title:** which audio tracks, Opus by channel layout or copy, PGS to text or
  copy, output names.
- From `xdis run`: the ledger's rules (WAL, `synchronous=FULL`, numbered migrations), leases with
  epochs, heartbeats, failure classes, the commit protocol, tool fingerprints, the worker binary
  deployed over ssh, xs-engine with verified transfers, `HostStats`, and the view's look.

### 1.4 What is wrong, and what it costs

1. **The queue cannot see episodes.** One xq job is a whole series. xq cannot reorder episodes,
   skip one, add one to a running series, or interleave two series. Recipes are chained with
   `--after`, so a failure in one series blocks the next.
2. **One queue.** Everything goes to xq's default group.
3. **Workers belong to a job.** The machines and slots are frozen into each queued snapshot. Two
   jobs running at once would each fill the same machines, and neither would know. Changing the
   fleet means re-queueing.
4. **State is in six places:** `xq.db`, `xdis.db`, JSON under each output directory, caches under
   `~/.cache/xdis-video` on each machine, monitor files on workstation1, and one-off databases. Nothing
   can answer "what is everything doing?" from one place.
5. **Progress is polled through ssh.** Every 1.5 s the runner starts an ssh command per machine
   that `tail`s FFmpeg's progress files. A second script reads that, adds mux progress by reading
   file offsets in `/proc`, and pipes the result to workstation1, where the monitor polls files twice a
   second. Telemetry is a third set of ssh streams.
6. **The monitor is hardcoded.** Host names, "THE DIRECTOR ENCODE FLEET", `S01E..` patterns and
   "x/10 episodes" are in the script. It was edited by hand for each title (`monitor.before-*.py`).
7. **Three encode paths** (`av1`, `video`, `run command`) with three worker protocols, three
   caches and three slot models. Scene detection, target quality and HDR exist only in the path
   that cannot deinterlace. QTGMC and OCR exist only in the path with no ledger.
8. **Orchestration in Python threads** with no tests around scheduling. Changes were made by
   patching live runs (`mux-trials/`, `bridge.py`, backup copies of binaries).
9. **No detached work.** If the coordinator process dies, every in-flight chunk on every machine
   is lost, because each one hangs off an ssh command.

### 1.5 Conclusion

The pipeline is right. The structure is not. The rebuild keeps the pipeline and gives it one
scheduler, one ledger, one worker protocol, one event stream, and a queue with the right grain.

---

## 2. Decisions

**D1. xq owns the queues.** An xdis queue is an xq group. One xq job is one output file (one
episode). xq keeps order, priority, pause, dependencies, retries, hooks, notifications, history
and logs. xdis does not rebuild any of that. (`../xq/plan.md` §5 reached the same split from the
other side.)

**D2. One fleet daemon owns the machines.** A per-user daemon on the coordinator holds one
session per machine, the scheduler, the ledger, telemetry and the event stream. It starts on first
use (or by socket activation) and needs no attention. xq decides *which episodes are open*. The
daemon decides *which chunk runs where*.

**D3. The xq job is a thin client.** xq runs `xdis job run ID`. The client attaches to the daemon,
prints progress into xq's log, and exits with the job's result. Killing, pausing and restarting
the xq job does the same to the encode. Work in flight survives a client or daemon restart.

**D4. The fleet is never part of a job.** A job says what to make. Machines, slots and memory
limits are live fleet settings, changed with `xdis fleet` or in the monitor, and they apply to
every queue at once.

**D5. One agent per machine, one protocol.** The coordinator starts `xdis agent --stdio` locally
and connects to remote agents over SSH or a registered xsh service. The agent runs every kind
of task, samples the machine, and reports FFmpeg's progress. Tasks keep running if the session
drops, and the coordinator reattaches.

**D6. One ledger.** All work state is in `fleet.db`. Output directories hold published files and
nothing else. Scratch has one layout on every machine (§4.6).

**D7. One pipeline, written in Rust.** The indexed frame-exact pipeline of §1.3 is the pipeline.
Python stays only where the tool is Python: the VapourSynth script and pgsrip. HDR, target
quality and ladders are added to this pipeline later (G11), not kept as a second path.

**D8. The monitor is a client of the event stream.** It reads one socket. It has no names or
titles of its own. It runs on any machine through ssh.

**D9. Beside legacy, not on top of it.** The new code shares no state, no scratch and no binary
name with legacy xdis until cutover. Legacy finishes A Documentary and keeps the comics job.

**D10. The suite's contract.** Rust stable, the workspace's lints, `x-config` paths, `x-hosts`
(`hosts.toml`), `x-term` exit codes and themes, `x-time`, `docs/reference/events.md` for
`--progress=json`, man pages and completions from `x-docs`, bytes for paths.

### Alternatives rejected

- **xdis keeps its own queue daemon.** It would rebuild xq: groups, order, pause, retry, history,
  notifications, a service unit. Two queues to look at.
- **xq schedules chunks** (one xq job per chunk, `--on HOST`). xq would need staging, indexes,
  memory admission, transfers and verification. `../xq/plan.md` principle 7 rules it out.
- **No daemon: each xq job is its own coordinator, sharing machines through a lease table.**
  Every job would open its own sessions, sample memory on its own and start chunks into the same
  free memory. In-queue lookahead and cross-queue fairness would be negotiated between processes.
  One scheduler is simpler and can be tested as a pure function.
- **One xq job per series.** This is today's grain, and the cause of §1.4 items 1 and 3.

---

## 3. Glossary

| Term | Meaning |
|---|---|
| **Queue** | A named, ordered list of jobs. An xq group, plus a policy row in the ledger (weight, priority, hosts, default profile). |
| **Title** | What was added in one `xdis add`: a series, a season or a film. It groups jobs for display. |
| **Job** | One source file to one published file. One xq job. |
| **Spec** | A job's frozen description: source and its identity, output path, video, audio and subtitle settings. |
| **Profile** | Named default settings (`tv-1080p`, `film-qtgmc`) in `xdis.toml`. A recipe or flags override it. |
| **Recipe** | An optional TOML file for one title: inputs, output, profile, overrides, output names. |
| **Open** | A job whose xq job is running. Only open jobs get encode slots. xq's group slots set how many are open per queue. |
| **Task** | One step of a job that an agent runs: `stage`, `index`, `encode`, `audio`, `subs`, `mux`. |
| **Chunk** | An `encode` task: a fixed frame range of one job. |
| **Host** | A machine in `hosts.toml` with the role `xdis`. |
| **Slot target** | How many chunk costs a host may run at once. Live. Zero drains the host. |
| **Agent** | `xdis agent --stdio` on a host. |
| **Fleet daemon** | `xdis daemon` on the coordinator. |

---

## 4. Architecture

```text
 you                          coordinator (main)                                  each host
┌──────────────┐   ┌─────────────────────────────────────────────────┐      ┌──────────────────────┐
│ xdis add     │──▶│ xq daemon          queues = groups, order,      │      │ xdis agent --stdio   │
│ xq, xq move… │──▶│                    priority, pause, retry, logs │      │  tasks: stage index  │
└──────────────┘   │    │ starts, per open job                       │      │   encode audio subs  │
                   │    ▼                                            │      │   mux                │
                   │ xdis job run ID    thin client: attach, report, │      │  vspipe │ ffmpeg     │
                   │    │ socket        exit with the result         │ ssh  │  progress, HostStats │
                   │    ▼                                            │NDJSON│  scratch + source    │
┌──────────────┐   │ xdis daemon        ledger (fleet.db)            │◀────▶│  cache               │
│ xdis monitor │◀──│   scheduler ─▶ sessions ─▶ agents               │ xs-  └──────────────────────┘
│ (any machine)│   │   transfers (xs-engine), reconcile with xq      │engine  local agent: a child
└──────────────┘   │   event stream (snapshot + deltas)              │        process, same protocol
                   └─────────────────────────────────────────────────┘
```

### 4.1 The life of an episode

1. `xdis add -q docs documentary.toml` resolves the recipe. For each source file it probes the
   file, freezes a spec, writes a job row, and runs
   `xq add -g docs -n documentary.s01e05 --retry 8 --retry-on 75 --backoff --retry-interrupted -- xdis job run J17`.
   It records the xq id beside the job.
2. The daemon sees new jobs. For the next jobs in each queue (it reads the order from xq) it
   **prepares** ahead: stages the source on hosts, builds indexes, extracts and OCRs subtitles,
   and encodes audio. Preparing uses no encode slots.
3. xq starts the job when the queue has a free slot. The client attaches. The job is **open**.
4. The scheduler hands the job's chunks to hosts (§4.4). Agents encode, check and report. The
   daemon pulls each chunk, checks it against the agent's manifest, and records it.
5. When every chunk is verified, a `mux` task joins video, audio, subtitles, chapters and
   metadata. The result is checked and published through a commit intent.
6. The client prints the published path and exits 0. xq marks the job succeeded and starts the
   next one. Scratch for the job is released.

### 4.2 Workspace

Crate names avoid legacy's (`xdis`, `xdis-ledger`, `xdis-proto`) so both build in one workspace.

| Crate | Purpose | Depends on I/O? |
|---|---|---|
| `xdis-core` | Ids, `Spec`, `Profile`, task and job state machines, failure classes | No |
| `xdis-wire` | Message types: client to daemon, daemon to agent, events. Versioned | No |
| `xdis-sched` | The scheduler as a pure function over a state snapshot | No |
| `xdis-store` | `fleet.db`: schema, migrations, queries | SQLite |
| `xdis-pipeline` | Probe model, track selection, chunk plan, encode and mux argv, checks, naming | Runs tools |
| `xdis-agent` | Task runner, process groups, progress, `HostStats`, scratch and source cache | Yes |
| `xdis-fleet` | The daemon: sessions, dispatch, transfers, xq reconcile, event stream | Yes |
| `xdis-monitor` | View model and ratatui widgets, fed by events | Terminal |
| `xdis-cli` | The binary (`xdis2`, later `xdis`) | Yes |

Taken from the suite: `x-config`, `x-hosts`, `x-term`, `x-time`, `x-docs`, `xs-engine`. Taken
from legacy by moving, not copying: `cpus.rs` and the `HostStats` sampler into common crates
(`../xq/plan.md` QH-6), the ledger's `open_database`, process groups (`xdis-jobs/process.rs`),
fingerprints, the worker deploy (`remote.rs`), and the view's style and bars (`view.rs`).

### 4.3 The ledger (`~/.local/state/xcalibur/xdis2/fleet.db`)

| Table | Holds |
|---|---|
| `queues` | name, priority, weight, hosts filter, default profile, prepare-ahead depth |
| `titles` | name, queue, recipe text as added, added time |
| `jobs` | title, spec (JSON), source identity, output path, xq id, state, attempts, timings |
| `tasks` | job, kind, frame range or track, state, host, lease epoch, attempts, failure class |
| `artifacts` | task, path, size, xxh3-128, where it is (host, scratch path) |
| `hosts` | name, slot target, min free memory, state (active, draining, offline), facts and tool fingerprints |
| `staged` | job, host, source cache key, index state |
| `intents` | commit intents for publishing |
| `events` | the last N events, for the monitor's log and for late subscribers |

Rules: WAL, `synchronous=FULL`, foreign keys, numbered migrations, one writer (the daemon). The
CLI reads through the daemon, or opens the database read-only when the daemon is down.

Job states: `added → preparing → ready → open → muxing → published`, and `failed`, `stopped`
(killed in xq), `withdrawn` (removed from xq). Task states: `planned → leased → running →
returned → verified`, and `failed`.

### 4.4 The scheduler

One function: `plan(state) -> Vec<Action>`. `state` is hosts (target, running costs, free memory,
tools, staged jobs), queues (policy, paused) and open jobs with their runnable tasks. Actions are
`Assign`, `Stage`, `Index`, `Cancel`. It has no clock and no I/O, so it runs under a simulated
fleet in tests (G10.1).

Rules, in order:

1. **Never exceed a host.** Running costs stay within the slot target. A task starts only when
   free memory ≥ the host's `min_free_mib` + the task's reservation + reservations started in the
   last 6 s.
2. **Queue priority is strict.** A higher-priority queue's runnable chunks go first.
3. **Equal priority shares by weight.** Among queues of one priority, the next slot goes to the
   queue furthest below its weighted share of slot-seconds (deficit round robin).
4. **Inside a queue, the earliest open job first.** Later open jobs take only slots the earlier
   job cannot use. This is lookahead.
5. **A chunk goes only to a host where its source is staged and indexed**, which has the tools
   its spec needs, and which the queue's host filter allows.
6. **Prepare in order.** A host stages and indexes the open jobs first, then the next
   `prepare_ahead` jobs of each queue. One staging stream per host.
7. **`schedule = "files"`** keeps a job on one host. Hosts are assigned in rotation.
8. **Retries.** Transient failures (full disk, lost connection, timeout): up to 5, with backoff.
   Deterministic failures: once more, on another host if there is one. Capability failures: only
   hosts with the tool. A lost session is not an attempt. After that the job fails, and the queue
   goes on.

### 4.5 Protocols

**Client to daemon.** A Unix socket at `$XDG_RUNTIME_DIR/xcalibur/xdis2.sock`. One JSON object per
line. The daemon checks the peer's uid. Requests: `Hello`, `AddTitle`, `Attach {job}`,
`Heartbeat`, `Stop {job}`, `Subscribe {since}`, `SetSlots`, `SetHost`, `SetQueue`, `Snapshot`.
A subscriber gets one `Snapshot` and then deltas with sequence numbers.

**Events.** `queue`, `job`, `task`, `progress` (frames, fps, per task, at most twice a second),
`host` (state, slots), `stats` (`HostStats`, once a second), `transfer`, `log`. These are the
monitor's only input, and `xdis events --json` prints them.

**Daemon to agent.** NDJSON over `ssh HOST xdis agent --stdio`, version 2. To the agent:
`Hello`, `Assign {task}`, `Cancel`, `Signal`, `SetLimits`, `Release {job}`, `Ping`. From the
agent: `Hello {facts, tools, resumed tasks}`, `Started`, `Progress`, `Done {manifest}`,
`Failed {class, message}`, `Stats`, `Pong`.

**Bytes.** Every transfer starts on the coordinator and goes through xs-engine: sources pushed to
a host's cache, results pulled back, each checked by size and xxh3-128 before it is trusted.
One staging batch per host can send two sources, and each host can have two return batches
in progress. A returned file that needs another transfer attempt keeps its lease.

### 4.6 Scratch layout (the same on every host)

```text
<scratch>/xdis2/
  sources/<source-key>/source.mkv        the staged source, shared by every job that uses it
  sources/<source-key>/index/            BestSource index
  source-uploads/                       incomplete batched uploads, before verification
  incoming/                             incomplete return batches, on the coordinator
  jobs/<job-id>/chunks/00014.mkv         verified results (+ .partial, .progress while running)
  jobs/<job-id>/audio/ subs/ mux/
  agent/tasks.json                       what is running, for reattaching
```

`<scratch>` comes from `hosts.toml` (`[host.xdis] scratch`). `source-key` is the source's size,
mtime and the xxh3 of its first and last 16 MiB. A host that can read the library directly
(`[host.xdis] library = "/media/library"`) skips staging and reads the source in place.

### 4.7 Configuration

```toml
# ~/.config/xcalibur/hosts.toml (the suite's file; xdis adds its table)
[[host]]
name = "workstation1"
transport = "xsh"
ssh = "workstation1"              # SSH destination for administration
roles = ["xdis"]
[host.xdis]
scratch = "~/.cache"        # an NVMe directory
slots = 4                   # the starting slot target
min_free_mib = 4500
# min_scratch_free_mib = 4096   # evict unused sources below this free space
# staging = "whole"         # whole sources, not each chunk's piece (G27); pieces unless library is set
# cores = 8                 # physical cores to use for tasks, or "-2" (all but two), "leave-threads=4",
                            # "fast" or "slow"; or set cpus to logical CPU IDs
# peer = "me@192.168.1.5"   # other workers may copy whole sources from it, by this ssh address
# bandwidth = "50M"          # the most that copies to it take a second, and those from it
# cpu = "50%"               # the most that all tasks together use of the processor (G15.4)
# lp = 5                    # the encoder's threads here, 1 to 6, instead of video.lp (G15.5)
# max_temp = 85             # °C; the share of the processor goes down where it gets hotter (G17.3)
# max_watts = 300           # the same for what it draws
# yield = true              # tasks run at the lowest priority, so other programs go first
# time_zone = "Europe/Berlin"   # for the schedule, when the machine does not name its own
# runtime = "~/.local/share/xdis-runtime"   # override the runtime path on this host
# keepalive = ["ssh", "workstation2-windows", "wsl.exe", "-d", "archlinux", "…"]   for the WSL guest
# [[host.xdis.schedule]]    # other settings at some hours (G17.1); below the other keys
# days = "mon-fri"
# from = "09:00"
# to = "18:00"
# slots = 2
# [host.xdis.busy]          # other settings while other programs need the machine (G17.2); also below
# cores = 4
```

The coordinator reads both files again when they change, or on `xdis2 fleet reload`. A mistake changes
nothing. Only the name and scratch folder of its own machine wait for a restart. A machine that is
taken out of the file finishes its chunks first and keeps its files; `xdis2 fleet remove` also
deletes what xdis2 made there.

Install the agent and its runtime on the worker and pair the two machines. On `workstation1`, add
the following to the worker's `xsh.toml`, then apply it with `xsh reload`.

```toml
[services.xdis-agent]
exec = ["xdis2", "agent", "--stdio"]
args = [["--host", "workstation1", "--scratch", "~/.cache"]]
```

The argument list must match the host name and scratch path in `hosts.toml`. When the host
sets a runtime override, append `"--runtime-dir"` and the configured path to that list. The
coordinator uses the same pinned peer for the agent stream, staged sources and returned chunks.
`transport = "auto"` and `transport = "ssh"` keep the existing SSH fleet path.
`fleet add` sets up an SSH host: it checks and copies everything, and writes the file last. `fleet upgrade`
replaces the program at `agent` over plain SSH, checked, with the one before kept as `NAME.previous`.
`optional = true` marks a machine that comes and goes. `runtime push` uses the SSH destination. `doctor` probes local and SSH fleet targets.

```toml
# ~/.config/xcalibur/xdis.toml
[fleet]
coordinator_scratch = "/mnt/nvme/xdis"

[queue.docs]
weight = 3
open = 2                    # xq slots for the group: the current episode and one lookahead
prepare_ahead = 1
profile = "documentary"

[queue.tv]
weight = 1
hosts = ["workstation1", "workstation2"]
profile = "tv-1080p"

[profile.documentary]
video = { deinterlace = "auto", crf = 23, preset = 4, lp = 3, chunk_seconds = 100 }
audio = { mode = "opus", tracks = [0], surround_kbps = 512 }
subtitles = { mode = "tesseract" }
output_name = "{title}.S{season:02}E{episode:02}.{episode_name}.{height}p.BluRay.AV1.Opus.{channels}-XDiS.mkv"

[tools]
runtime = "~/.local/share/xdis-runtime"   # ffmpeg, ffprobe, VapourSynth plugins, havsfunc, OCR Python
```

A recipe (optional, one per title) has `name`, `input`, `output`, `profile`, any override of the
profile's tables, and `[output_names]`. Legacy recipes load unchanged except for `[[workers]]`
and `[mux]`, which are refused with a pointer to `hosts.toml`.

### 4.8 Command line

```sh
xdis add -q docs documentary.toml old-documentary.toml     # titles from recipes
xdis add -q tv --profile tv-1080p -o /media/encodes/Show "/media/tv/Show/Season 01"
xdis plan old-documentary.toml          # what would be queued: one line per file, and why any is refused

xdis queue                           # queues: policy, open, waiting, done, ETA
xdis queue new tv --weight 1 --open 2 --hosts workstation1,workstation2
xdis queue set docs weight=3
xdis queue show docs                 # its jobs, in order, grouped by title, with progress
xdis queue pause|resume docs         # xq pause -g, said once
xdis job show|log|retry|stop|rm JOB  # JOB: an xdis id, an xq id or name

xdis fleet                           # hosts: running/target, free memory, fps, tools
xdis fleet slots main=5 workstation1=4 workstation2=2
xdis fleet drain|resume workstation2
xdis doctor                          # reach, deploy, tools, versions, a test transfer and a test chunk

xdis monitor [--on HOST]             # the live view
xdis events [--json]
xdis daemon | xdis service install
```

Everything also shows in xq, because the jobs are xq's: `xq`, `xq list -g docs`,
`xq move 47 --before 45`, `xq first 52`, `xq pause -g tv`, `xq log documentary.s01e05 -f`.

---

## 5. What xdis needs from xq

| Need | xq today | Story |
|---|---|---|
| Groups with slots, made on first use | Done | n/a |
| Names, priorities, `move`, `first`, pause per group, `--retry-on`, `--retry-interrupted` | Done | n/a |
| The queue's order for a group, as JSON | Done (`xq list -g G --json`) | n/a |
| A stream of adds, moves and removals | Done (`xq events --json`) | n/a |
| Percent and ETA for a job in `xq` | Not yet | QE-2, QH-1 |
| Add many jobs in one call, all or none | Not yet. `xdis add` loops and rolls back on error | new, S |
| Exit 20 from a job shown as `interrupted`, not `failed` | Not yet | QH-4 |
| The daemon run as an xq service | Not yet. systemd user unit until then | QD |

Nothing in phase 1 to 4 below waits for xq work. The missing rows make things nicer.

---

## 6. Epics and stories

Sizes: S (a day or two), M (about a week), L (more).

### G0: Foundations

**G0.1 Workspace.** S.
- AC: `tools/xdis2/crates/*` exist as in §4.2 and build in the suite's workspace with its lints.
- AC: `xdis2 --version`, `--help`, a man page and completions come from `x-docs`.
- AC: `scripts/check.sh` runs fmt, clippy with `-D warnings`, and this project's tests only
  (`-p` per crate, `CARGO_BUILD_JOBS=8`). `/tmp` on main is RAM, shared with running encodes:
  fixtures stay small, and a full-workspace test run is never part of the check.

**G0.2 Shared pieces out of legacy.** M.
- AC: `cpus.rs` and the `HostStats` sampler are common crates used by legacy xdis and the new
  agent. Legacy's tests still pass.
- AC: the ledger's `open_database` and the process-group code are used from where they are, or
  moved to common crates, with no copy.

**G0.3 The runtime bundle.** M.
*As the owner, I want one directory with every tool an encode needs, the same on every host.*
- AC: `xdis runtime build` makes `~/.local/share/xdis-runtime` from pinned inputs: `ffmpeg`,
  `ffprobe`, the VapourSynth plugins (BestSource, mvtools, znedi3, eedi3m, fmtconv, removegrain,
  miscfilters, nnedi3 weights), `havsfunc`, `mvsfunc`, `adjust`, and the OCR venv (pgsrip).
  Today's `~/.local/share/xdis-war` is the reference.
- AC: `xdis runtime push HOST` installs it. A manifest with hashes is the runtime's fingerprint.

### G1: Specs, profiles and the ledger

**G1.1 The ledger.** M.
- AC: the tables of §4.3 with migrations. Property tests: every state change is one of the
  allowed transitions. A crash between any two statements leaves a ledger that opens and
  reconciles.

**G1.2 Profiles and recipes.** M.
- AC: profiles load from `xdis.toml`. A recipe's tables override the profile's, field by field.
  Unknown fields are errors that name the file and line.
- AC: the two legacy examples (`../xdis/examples/video/*.toml`) load, less `[[workers]]` and
  `[mux]`.

**G1.3 Probe and decide.** M.
*As a user, I want each file's decisions made and shown before anything is queued.*
- AC: the probe records streams, field order, frame rate, start time, color tags, chapters,
  audio layouts, and subtitle codecs and languages.
- AC: `deinterlace = "auto"` picks QTGMC for a known interlaced field order and nothing for
  progressive. Refused, with the reason: more than one video stream, VFR, a non-zero start,
  HDR that would go out in 8 bits, Dolby Vision without a base layer (profile 5), formats other
  than 8- or 10-bit 4:2:0, a Tesseract track with no
  language tag.
- AC: `xdis plan` prints one line per file: source, decisions, chunk count, output name, or the
  refusal. It contacts no host. `--json` for scripts.

**G1.4 Output names.** S.
- AC: the profile's `name` template fills from the source's parsed name (title, season, episode,
  episode name) and the spec (height, channels). `[output_names]` overrides per file.
- AC: two sources that would publish to one path are an error at `add`. An existing file at the
  path without a matching receipt is an error at `add`.

**G1.5 Job identity.** S.
- AC: a job's identity is its source identity, output path and the settings that change the
  picture or sound. Adding the same identity again returns the existing job. Changing only the
  name or the queue keeps verified chunks.

### G2: Queues on xq

**G2.1 `xdis add`.** M.
*As a user, I want to add a series to a queue in one command, and see each episode in xq.*
- AC: one xq job per file, in the queue's group, named `<title-slug>.<episode>`, labelled with the
  title, with the command and retry options of §4.1.
- AC: all or nothing: if any xq add fails, the jobs already added are removed and the ledger rows
  are rolled back.
- AC: `-q` defaults to `default`. `--priority`, `--after JOB`, `--at TIME` pass through to xq.
- AC: it prints the new ids. On a terminal it prints a table: episode, chunks, output.

**G2.2 Queue policy.** S.
- AC: `xdis queue new|set|rm` writes the `queues` row and sets the xq group's slots to `open`.
- AC: `[queue.NAME]` in `xdis.toml` is the default for a queue first named in `add`.
- AC: a queue that has never been configured works: weight 1, priority 0, open 1, every host.

**G2.3 The thin client.** M.
- AC: `xdis job run ID` starts the daemon if nothing answers, attaches, and prints a line at each
  phase change and at most every 15 s while encoding. `--progress=json` writes the suite's events
  to stderr.
- AC: exit codes: 0 published; 1 failed; 20 stopped by the daemon's drain; 66 no such job;
  75 the daemon could not be reached or went away (xq retries with backoff).
- AC: SIGTERM (`xq kill`) stops the job: its running chunks are cancelled, verified chunks stay.
  `xq restart` continues from them.
- AC: the client heartbeats every 2 s. Missed heartbeats on an open connection mean the client is
  frozen (`xq pause JOB`): the daemon starts no new chunk for the job until they return. A closed
  connection with no goodbye holds the job the same way and never cancels running chunks.

**G2.4 Reconcile with xq.** M.
*As a user, I want xq to be the truth about order and membership.*
- AC: the daemon follows `xq events --json` and reads `xq list -g G --json` when it needs order.
  It never keeps its own copy of the order.
- AC: an xq job removed while queued makes the xdis job `withdrawn`, and its scratch is released.
  An xq job moved to another group moves the xdis job's queue.
- AC: if xq cannot be reached, open jobs go on, and nothing new is prepared.

**G2.5 Views of a queue.** S.
- AC: `xdis queue` and `xdis queue show` join xq's states with the ledger's progress, grouped by
  title, in start order. `--json`.

### G3: The fleet daemon

**G3.1 Daemon and socket.** M.
- AC: one daemon per user, with a lock. The socket is 0600 in a 0700 folder, and the peer's uid is
  checked. `xdis service install` writes a socket-activated systemd user unit.
- AC: SIGTERM drains: no new tasks, running tasks finish (or stay detached on their hosts),
  clients are told and exit 20. A second SIGTERM cancels tasks.

**G3.2 Sessions.** M.
- AC: one ssh session per host through x-hosts' private config (control master, `BatchMode`,
  strict host keys). The local agent is a child with pipes.
- AC: a host that misses three pings (5 s apart) loses its leases, unless its agent reports the
  tasks still running when the session returns. Reconnects back off from 5 s to 60 s.
- AC: a host's `keepalive` command (the WSL keeper) is run and restarted by the daemon.

**G3.3 Deploy and fingerprint.** M.
- AC: the agent binary is copied to hosts of the same platform as the coordinator, as legacy
  does. Other platforms need the binary installed, and `doctor` says so.
- AC: each host's `Hello` carries the agent build, the runtime's fingerprint and the FFmpeg
  version. A host whose FFmpeg version or runtime differs from the coordinator's gets no encode
  tasks, and the monitor and `xdis fleet` say why.

**G3.4 Dispatch.** M.
- AC: the daemon calls the scheduler when anything changes and at least once a second, and
  carries out its actions. Every assignment is a lease with an epoch. A reply with an old epoch
  is ignored.
- AC: on start, the daemon rebuilds its state from the ledger and the agents' `Hello`s. Tasks
  still running on hosts are adopted, not restarted.

**G3.5 Live fleet settings.** S.
- AC: `xdis fleet slots H=N` and `drain|resume` change the `hosts` row and apply at the next
  scheduler pass. Lowering a target lets running chunks finish. The change survives a restart.

**G3.6 The event stream.** M.
- AC: `Subscribe` returns a snapshot, then deltas in order. A slow subscriber is dropped, never
  waited for. `Subscribe {since}` replays from the `events` table when it can.
- AC: `xdis events --json` prints the stream. The schema is documented in `docs/` and tested.

### G4: The agent

**G4.1 Task runner.** M.
- AC: each task runs in its own process group, with the argv and environment from `Assign`.
  `Cancel` sends SIGTERM, then SIGKILL after 10 s. Output goes to a per-task log in scratch.
- AC: a task's result is written under a temporary name, checked, then renamed. `Done` carries a
  manifest: path, size, xxh3-128.

**G4.2 Progress without polling.** S.
- AC: the agent reads each encode's FFmpeg `-progress` output from a pipe and sends `Progress`
  (frames, fps) at most twice a second. No ssh command is started to read progress.

**G4.3 Host stats.** S.
- AC: `Stats` once a second: what legacy's `HostStats` has (CPU per thread, load, memory, swap,
  ARC, network, disk, temperatures, power where readable), plus free memory as `MemAvailable`,
  scratch free space, and GPU load, temperature and memory where exposed.
- AC: inside WSL, missing temperatures and clocks are reported as absent, not zero.

**G4.4 Limits on the host.** S.
- AC: the agent refuses to start a task when free memory is below the limit it was given, even
  if the daemon asked. The refusal is a transient failure that is not an attempt.
- AC: `SetLimits` can pin the agent's tasks to a set of physical cores (for the Windows half-CPU
  limit and for keeping main responsive).

**G4.5 Detached tasks.** M.
*As the owner, I want a daemon restart or a network drop to cost nothing.*
- AC: tasks keep running when stdin closes. `agent/tasks.json` records them. A new session's
  `Hello` lists running and finished tasks, and the daemon adopts them.
- AC: an agent with no session for 30 minutes stops starting anything and leaves results in place.

**G4.6 Scratch and the source cache.** M.
- AC: the layout of §4.6. `Release {job}` removes a job's directory. Sources are kept while any
  job in the ledger uses them, then removed least recently used first when scratch is under its
  free-space floor.
- AC: staging is resumable and checked. Two jobs from one source stage it once.

### G5: Bytes

**G5.1 Transfers.** M.
- AC: push and pull through xs-engine with `--no-fallback`, resumable, batched, at most two
  pushes and two pulls per host. Every received file is checked against its manifest.
- AC: transfers emit `transfer` events with bytes and rate.

**G5.2 Sources read in place.** S.
- AC: a host with `library` set gets the source's path under it and no staging. The agent checks
  the source's identity before use.

**G5.3 Where chunks collect and mux runs.** M.
- AC: by default verified chunks are pulled to `coordinator_scratch`, and the mux runs there.
- AC: `[fleet] mux_host = "workstation1"` collects chunks on that host instead (its own chunks by
  hardlink, others relayed through the coordinator), runs the mux there, and returns the result.
- AC: the library's disks see one sequential write per episode: the published file.

### G6: The video pipeline

**G6.1 Index.** S.
- AC: an `index` task builds the BestSource index and checks the frame count and rate against the
  plan. A QTGMC job's count and rate are doubled. A mismatch is a deterministic failure.

**G6.2 Encode a chunk.** M.
- AC: `vspipe` (whole source opened, then trimmed) into
  `ffmpeg -c:v libsvtav1 -crf N -preset N -svtav1-params lp=N`, with the keyframe interval,
  time base, color tags and pixel format legacy's `worker.py` uses. The argv is the same on every
  host and is covered by a golden test.
- AC: the result is checked: AV1, the planned pixel format, the exact frame count, zero start,
  the planned rate.
- AC: a task's memory reservation comes from the spec: 3,500 MiB with QTGMC, 1,600 without. Its
  cost is 1.
- Verified on main on 2026-12-11. The coordinator encoded two six-second samples in two chunks
  each. The progressive sample produced 180 AV1 frames at 30000/1001. QTGMC produced 360
  10-bit AV1 frames at the planned 60000/1001 rate within Matroska timestamp rounding. Both
  outputs started at zero and decoded cleanly.
- The fleet smoke test verified another 24 QTGMC chunks across main, Workstation1 and Windows WSL.
  Both published samples decoded to 3,000 10-bit AV1 frames at 50 fps.

**G6.3 Audio.** S.
- AC: an `audio` task encodes the selected tracks to Opus (bitrate by layout, `mapping_family 1`
  above stereo, the 5.1(side) fix) or marks them for copy. It runs during encoding, on the mux
  host.

**G6.4 Subtitles.** M.
- AC: a `subs` task per bitmap track with `mode = "tesseract"`: extract PGS, read it with `ocr.py`,
  check the text is not empty. Text tracks are copied. Language, title and dispositions carry
  over, and OCRed tracks are titled as such.
- AC: results are kept by content and OCR settings, so a retry or a re-add does not OCR again.

**G6.5 Mux and check.** M.
- AC: concat of the verified chunks with stream copy, plus prepared audio and subtitles,
  chapters, metadata and attachments from the source.
- AC: checks before publishing: AV1 video, frame count, rate, audio and subtitle track counts,
  chapter times equal to the source's, and the source's identity unchanged.

**G6.6 Publish.** S.
- AC: publishing goes through a commit intent: write beside the target, fsync, record, link
  without replacing, fsync the directory. A crash at any point is completed or rolled back at the
  next start. A receipt in the ledger marks the file as published by this job.
- AC: a job whose output is already published is `published` at once and uses no host.

**G6.7 Parity with legacy.** M.
- AC: one episode of the documentary encoded by the new pipeline has the same frame count, rate,
  tracks, chapters and encoder settings as legacy's published file for that episode. On a sampled
  minute, its VMAF against the source is within 0.5 of legacy's.

### G7: Scheduling in practice

**G7.1 The scheduler.** L.
- AC: the rules of §4.4, as a pure function, with the tests of G10.1.

**G7.2 Lookahead.** M.
- AC: with `open = 2`, when the first job has no chunk waiting, free slots encode the second.
  A retried chunk of the first job goes ahead of the second job's chunks. Running chunks are
  never cancelled for priority.
- AC: with `prepare_ahead = 1`, the job after the open ones is staged and indexed on every
  allowed host and its subtitles and audio are prepared before xq opens it.

**G7.3 Queues side by side.** M.
*As a user, I want a TV queue to make progress while the documentaries run, in a share I choose.*
- AC: two queues of equal priority with weights 3 and 1 get slot-seconds within 10% of 3:1 over
  an hour when both have work.
- AC: a queue with higher priority takes every slot it can use, and the other continues on what
  is left. A paused queue (xq) uses nothing, and its share goes to the others.
- AC: a queue limited to some hosts never runs elsewhere.

**G7.4 Estimates.** S.
- AC: each open job has an ETA from its measured fps. Each queue has an ETA from the fleet's
  recent frames per slot-second and the frames it has left. The monitor and `xdis queue` show both.

**G7.5 Slot advice.** S, later.
- AC: `xdis fleet tune HOST` steps a host's target up and down during a run and reports fps and
  memory at each step. It changes nothing unless asked.

### G8: The monitor

**G8.1 The view model.** M.
- AC: `xdis-monitor` builds its whole state from a snapshot and deltas. A recorded event file
  replays into it. Snapshot tests cover 80×24, 125×40 and 200×60.

**G8.2 The screen.** L.
*As the owner, I want one screen that shows every queue, every encode and every machine.*

```text
 XDIS  •  2 queues  •  3 hosts  •  9/9 slots  •  85.4 fps  •  today 3 episodes, 41.2 GiB → 9.8 GiB
 ─ QUEUES ───────────────────────────────────────────────────────────────────────────────────────
  docs  ▶ w3   open 2   waiting 31   done 4    ETA Sat 14:10    A Documentary, An Old Documentary
  tv    ▶ w1   open 1   waiting 22   done 0    ETA Mon 02:30    Show Name S01
 ─ ENCODES ──────────────────────────────────────────────────────────────────────────────────────
  docs  A Documentary  S01E05  ████████████░░░░░░░░░░░░  36.4%  113,591 / 312,096  85.4 fps  39m
        chunks ▮▮▮▮▮▮▮▮▮▮▮▮▮▮▯▯▯▯▯▯▯▯▯▯····························  14 verified  9 encoding
        main 3 at 31.0 fps  •  workstation1 3 at 29.8  •  workstation2 3 at 24.6  •  audio done  •  subs OCR 2/2
  docs  A Documentary  S01E06  preparing  •  indexed on main, workstation1  •  staging on workstation2 61%
  docs  A Documentary  S01E04  muxing on main  ██████████░░░░░░  63.0%  •  8.1 GiB written
 ─ FLEET ────────────────────────────────────────────────────────────────────────────────────────
 ╭─ main  3/3 ────────────────╮ ╭─ workstation1  3/3 ────────╮ ╭─ workstation2  3/3 (WSL) ──╮
 │ CPU  92%  ━━━━━━━━━━━━━━━╸ │ │ CPU  97%  ━━━━━━━━━━━━━━━━ │ │ CPU  88%  ━━━━━━━━━━━━━━╸  │
 │ history ▅▆▇▇█▇▇█▇▇▆▇█▇▇█   │ │ …                          │ │ …                          │
 │ Memory 37.1 / 61.0 GiB     │ │ free for xdis 10.3 GiB     │ │ free 10.1 GiB  low 6.2     │
 │ Net ↓ 1.2 MiB/s ↑ 48 MiB/s │ │ scratch 412 GiB free       │ │ no temperatures in WSL     │
 │ CPU 71°C  NVMe 48°C        │ │ 00 ━━━━╸ 96%  01 ━━━━━ 99% │ │ …                          │
 ╰────────────────────────────╯ ╰────────────────────────────╯ ╰────────────────────────────╯
 ─ LOG ──────────────────────────────────────────────────────────────────────────────────────────
  07:58 published A.Documentary.2017.S01E04.Resolve…  (31.2 GiB → 7.4 GiB, 58m)
 q quit  ←→ host  +/− slots  d drain  Tab pane  ↑↓ select  p pause  K stop  r retry  l log  ? help
```

- AC: the four panes above, from events only. Queues: state, weight, open, waiting, done, ETA,
  titles. Encodes: one block per open or preparing job with a progress bar, frames, fps, ETA, a
  chunk strip colored by state, per-host activity, and audio, subtitle, transfer and mux
  progress. Fleet: a panel per host with what today's monitor and legacy's view show (CPU, history,
  per-thread meters, load, memory, swap, ARC, storage, network, disk, temperatures, slots,
  fps). Log: the last events.
- AC: the look comes from x-term themes. The default is legacy's: greys, crimson bars, green to
  red temperatures. A `--theme` with today's green-to-crimson gradient exists.
- AC: narrow or short terminals drop detail in a fixed order (per-thread meters, then history,
  then the log) and never wrap.
- AC: it redraws only changed cells, at most 10 times a second, and uses under 2% of one core
  when idle.

**G8.3 Keys.** M.
- AC: choose a host and change its slot target, drain or resume it. Choose a queue and pause or
  resume it. Choose a job and stop, retry, move it up or down (through xq), or open its log.
- AC: every key is also a command (§4.8). The monitor holds no state of its own.

**G8.4 On another machine.** S.
- AC: `xdis monitor --on main` from workstation1 runs `ssh main xdis events --json` and draws
  locally. It reconnects with backoff and shows the age of its last event when the link is down.
- AC: `xdis monitor --kiosk` hides the key bar and never exits on a lost link, for a screen that
  is left on.

**G8.5 Extra sensors.** S.
- AC: `[[sensor]]` in `xdis.toml` names a command per host that prints JSON once a second (label,
  value, unit). The agent runs it, and its values appear in that host's panel. The wall-power
  meter and the Radeon panel of today's monitor become two sensor commands, not monitor code.

**G8.6 A window.** L, later.
- AC: a Blackbird window draws the same view model. Not before G8.1 to G8.4 are done.

### G9: Running it

**G9.1 `xdis doctor`.** M.
- AC: for each host: reachable, agent deployed and current, runtime fingerprint, FFmpeg version,
  scratch writable with free space, a push and a pull, and a 2-second test chunk encoded and
  checked. Each failure says how to fix it.

**G9.2 Notifications.** S.
- AC: xq's rules cover jobs (`when = ["failed@docs", "succeeded@docs"]`). The daemon also raises
  one for a host offline over 5 minutes, and for a queue that finished.

**G9.3 Windows.** M.
- AC: the WSL guest is a host like the others: `keepalive`, `min_free_mib`, and a core limit.
  The memory watch of today's monitor is the agent's `MemAvailable` and a low-water mark in its
  panel.
- AC: a WSL restart mid-run costs only the chunks that were running there.

**G9.4 Cutover.** M.
- AC: with no legacy job in xq, `xdis2` is installed as `xdis` and legacy as `xdis-legacy`.
  `dekai.sh` and the comics run keep working through `xdis-legacy`.
- AC: published files from legacy runs are recognized: `xdis add` of a title whose outputs exist
  with legacy receipts marks those jobs published and queues only the rest.
- AC: `~/.local/share/xdis-war` and the state under `~/.local/state/xcalibur/xdis/` are archived,
  not deleted, after one full title has gone through the new tool.

### G10: Tests

**G10.1 The scheduler under simulation.** L.
- AC: a simulated fleet (hosts with memory curves, tasks with durations, failures injected) runs
  thousands of seeded scenarios. Properties: a host's target and memory rule are never broken, no
  task runs twice at once, every job ends published or failed, in-queue order holds, and weighted
  shares converge.

**G10.2 Fake tools.** M.
- AC: stand-ins for `ffmpeg`, `ffprobe`, `vspipe` and the OCR tool make tiny valid outputs fast,
  so the whole path (add, prepare, encode, mux, publish) runs in CI in seconds with three local
  agents.

**G10.3 Faults.** M.
- AC: kill the daemon, an agent, a client and xq at random points in a busy run. After restart
  every job finishes, nothing is encoded twice that was verified, and nothing is published twice.
- AC: a fault at each step of a commit intent is completed or rolled back.

**G10.4 A real smoke test.** S.
- AC: `scripts/smoke.sh` encodes a 60-second interlaced sample on the three real hosts in two
  queues and checks the result.

### G11: Later

- **G11.1 HDR and Dolby Vision** (L): **done 2026-12-15 for HDR10 and HLG, and
  2027-01-01 for Dolby Vision; HDR10+ is dropped, and said so.** See "G11.1 status" and "G21.6 status" below.
- **G11.2 Target quality and zones** (L): legacy `av1/quality.rs`, as probe tasks before encode.
- **G11.3 Scene-aware chunks** (M): legacy `xdis-media/scenes.rs`, as a chunk planner.
- **G11.4 Inverse telecine and VFR** (L): for DVD-era TV shows that G1.3 refuses.
- **G11.5 Ladders** (M): legacy `av1/ladder.rs` as a pipeline that shares the fleet.
- **G11.6 Comics and commands** (L): `comics-avif`, `run command` and `xd` as pipelines on the
  new agent, then retire `xdis-legacy`.

---

## 7. Order of work

| Phase | Stories | What you can do at the end |
|---|---|---|
| 1. One episode, one host | G0.1, G0.3, G1.1 to G1.3, G4.1, G4.2, G6.1 to G6.6, G10.2 | `xdis2 job run` encodes and publishes one episode on main, with tests |
| 2. The fleet | G0.2, G3.1 to G3.5, G4.3 to G4.6, G5.1, G5.2, G7.1, G9.1, G10.1 | One episode across main, workstation1 and workstation2, surviving a daemon restart |
| 3. Queues | G1.4, G1.5, G2.1 to G2.5, G7.2, G7.3, G10.3 | `xdis2 add -q docs …` and `-q tv …`: two queues sharing the fleet, ordered in xq |
| 4. The monitor | G3.6, G8.1 to G8.5, G7.4 | The screen of G8.2 on workstation1, with keys |
| 5. Cutover | G6.7, G5.3, G9.2 to G9.4, G10.4 | `xdis` is the new tool. The scripts are retired |
| 6. Later | G11.1 first, then by need | HDR titles, quality targets, DVD shows, comics |

### Phase 1 status (2026-12-11): done

The binary is `xdis2`, beside legacy `xdis` until the cutover. Its settings file is
`~/.config/xcalibur/xdis2.toml` (`$XCAL_XDIS2_CONFIG`), and its ledger is
`~/.local/state/xcalibur/xdis2/fleet.db` (`$XCAL_XDIS2_DB`).

- **Crates.** Five crates sit in `tools/xdis2/crates`:
  - `xdis-core`: settings, profiles, recipes, naming, decisions, specs and state machines;
  - `xdis-store`: the ledger;
  - `xdis-pipeline`: tools, probes, commands, checks and files;
  - `xdis-agent`: cancellable process groups, tasks and progress;
  - `xdis-cli`: the binary.
- **Commands.** `xdis2 plan`, `job add`, `job list`, `job show`, `job run` and `runtime manifest`.
- **How `job run --local` works.** It runs the fleet loop in miniature on this host:
  - tasks come from the ledger with leases and epochs;
  - encodes are gated on memory;
  - results are checked before they are recorded;
  - publishing goes through a commit intent.

  On SIGINT, SIGTERM or SIGHUP it cancels the process groups and exits 20. On a failure it starts
  nothing new but lets running tasks finish. Either way a rerun goes on from the verified chunks.
- **Tests.**
  - Unit tests, including the encode argv pinned to legacy's and the documentary's chunk plan.
  - Six end-to-end tests on fake tools (`xdis-cli/tests/fakes/fake.py`): publish, retry and
    keep, signal and resume, refuse to overwrite, changed source, and manifest.
- **Smoke check on main.** Real tools from `~/.local/share/xdis-war` ran a 6 s 480i clip
  with 5.1 audio and chapters through QTGMC, SVT-AV1, Opus and the mux. The result was 360
  10-bit AV1 frames, Opus 5.1 and two chapters, checked, published, and decoded cleanly.
- The planner checks packet presentation timestamps against the nominal frame rate after
  sorting them into display order. It accepts container rounding and rejects mixed cadence
  before queueing. The real S01E02 remux still plans 305,468 output frames. A generated VFR
  clip is refused through the same `xdis2 plan` entry point.
- The S01E02 parity rehearsal verified both real PGS OCR tracks through Tesseract on main.

A Documentary finishes on legacy xdis well before phase 3. Its role here is the reference:
G6.7 compares against its published episodes. An Old Documentary is the first title through the
new queues, and TV shows are the test of a second queue.

Until phase 3, legacy can already queue more titles behind the running job:
`xdis queue add old-documentary.toml --after 1`.

### Phase 2 status (2026-12-11): in progress

- `xdis-sched` plans against host capacity, recent memory reservations, queue order, slot-time
  shares, source readiness, and per-file placement. The seeded fleet simulation and hour-long
  weighted-share test exercise scheduling independently of the daemon.
- `xdis-wire` defines the version 2 agent messages and bounds message sizes. Specs and agent
  messages preserve byte paths while keeping the existing encoding of UTF-8 paths.
- `xdis2 agent --stdio` starts detached workers, records their leases and results in scratch, and
  reports results, progress, and a host sample once a second. Legacy xdis and the agent use the
  same CPU topology and host sampler from `x-hosts`. The agent adds scratch free space and GPU
  data exposed by the DRM driver. Tasks inherit their assigned logical CPUs or physical cores.
- `xdis2 job run` attaches to the coordinator and starts it on demand. `--progress=json` reports
  the run through the suite's stderr event format. The coordinator serves a
  private Unix socket, keeps one agent session per host, and stores live slot and drain settings in
  the ledger. `xdis2 service install` writes socket-activated systemd user units. The tests verify
  inherited-socket activation and reject a second coordinator using the same database.
- The coordinator stages and verifies sources, builds shared per-host indexes, and pulls and
  verifies results through xs-engine. It reads sources in place for hosts with a configured
  library mapping. The mux and publication run on the coordinator.
- `xdis2 runtime build` assembles the pinned FFmpeg binaries, VapourSynth plugins and Python
  filters, and a relocatable pgsrip environment. The build reads the component files from
  `~/.local/share/xdis-war` and its OCR interpreter, and verifies the checked-in SHA256 pins.
  Use `runtime pin` to emit input hashes for a new reference build, and `runtime build --pins`
  to build from an explicitly supplied set. The Linux runtime uses the host's VapourSynth
  installation and Tesseract.
- `xdis2 runtime push HOST` copies the runtime with xs-engine, verifies its checksums on the host
  and activates the verified version with a symlink. Agents hold a version path for the life of
  their session. The coordinator deploys a checked executable to same-platform hosts in scratch.
  Other platforms can set `[host.xdis] agent` to a native installation.
- `xdis2 doctor` checks agent build, runtime, FFmpeg, scratch and data transfers. It encodes a
  two-second interlaced sample on each host and checks the pulled AV1 result on the coordinator.
- The pinned runtime had fingerprint `2c13fefe8538cb6c` on main, Workstation1 and Windows WSL.
  The doctor checks passed on all three. A synthetic 60-second interlaced episode exercised a
  real three-host restart. The coordinator was killed with one encode running per host and
  adopted all three leases at their original epochs. It verified 12 chunks with no retries
  (three on main, five on Workstation1 and four on WSL), then published 3,000 10-bit AV1 frames at
  50 fps. The published file decoded cleanly.
- The fleet test uses two SSH stand-ins and fake media tools. It kills and restarts the coordinator
  during an encode, adopts the remote leases, verifies three chunks totaling 750 frames, and
  checks publication and persistent fleet settings. Separate tests close and kill the agent's
  stdio session and verify successful reattachment and cancellation.
- The ledger orders unused source caches by last use and records an eviction before the agent
  removes files. Pending evictions survive coordinator restart. Sources referenced by queued,
  running, stopped or failed jobs are retained. Eviction clears only the index for sources
  read in place. It goes on while sources are copied to the host, and leaves room for them.
- Two synthetic interlaced inputs shared one verified upload batch on Workstation1 and another on
  Windows WSL. Both outputs decoded cleanly as 300-frame, 50 fps, 10-bit AV1. The fleet test
  also verified batches of returned chunks. A restart with a raised scratch floor reclaimed
  four staged copies on the real hosts while preserving both sources and outputs in the
  rehearsal directories.
- Legacy xdis and the new agent share `x-process` for spawning, signalling and reaping process
  groups. The legacy tool keeps its immediate cancellation. The new agent retains pause,
  resume and the SIGTERM grace period for both commands and pipelines. The legacy comics
  tests cover excluding a worker without an encoder before it can set the run's baseline.

### Phase 3 status (2026-12-11): queue integration

- `xdis2 add -q docs --priority N --after JOB --at TIME TITLE` plans the entire title before
  queuing it. xq creates one job per episode in a single transaction. The fleet ledger records
  a pending submission before contacting xq. An acknowledgement lost between the two ledgers
  can be recovered with the original submission key and xq job IDs. Install the corresponding
  xq build and restart its daemon before using `xdis2 add`.
- `xdis2 plan` and `xdis2 add` also accept several recipe files together. `add` checks output
  ownership and collisions across the invocation before submission. Each title keeps a separate
  ledger entry and durable xq submission. An isolated invocation queued two distinct titles in
  one `docs` group.
- `xdis2 queue new|set|rm|pause|resume` manages queue policy and xq groups. `xdis2 queue` and
  `xdis2 queue show NAME` join xq state and start order with the ledger's checked-frame counts,
  grouped by title. Both support `--json`.
- The coordinator subscribes to xq events and refreshes the order and membership of its tracked
  jobs. Queued lookahead stages and indexes sources and prepares audio and subtitles. Moves in
  xq change the individual job's queue. Removing a queued job withdraws it and releases its
  scratch, including exclusive staged copies. If xq goes away, attached jobs retain the fleet
  connection and queued preparation waits for xq to return.
- The ledger records an agent's capability refusal with the lease release. The scheduler keeps
  other hosts available, including configured hosts that can reconnect, and fails the job if
  no allowed placement remains after the recorded failures. An isolated OCR failure returned
  exit 1. An explicit retry after a coordinator restart cleared the refusal and published.
- Publish preflight requires a matching receipt for an existing output. `xdis2 job rename JOB
  NAME.mkv` changes the destination filename of an unpublished, idle job while preserving its
  identity and verified chunks.
- The isolated xq test exercises atomic rejection, reorder, group move, lookahead, pause,
  withdrawal and an xq restart with two open encodes. Both jobs publish with valid receipts and
  retain the leases of their verified chunks. The publication test reopens the ledger at
  each commit checkpoint and exercises a corrupted part and an occupied output.
- The mixed-run test uses two fixed random seeds to kill and restart xq, the coordinator, an
  agent and an xq-managed job client across four jobs in two queues. It checks that every job
  finishes, verified chunks keep their original lease and encode count, and each published file
  has one ledger event and a matching receipt. The coordinator commits the publication event
  with the receipt so recovery can provide the same evidence as an uninterrupted run.

### Phase 4 status (2026-12-11): monitor and events

- `xdis2 events --json [--since SEQ]` exports a snapshot followed by ordered state changes and
  ledger notices. The coordinator keeps a bounded history and closes lagging streams without
  waiting for clients. The record format and replay rules are in [docs/reference/events.md](docs/reference/events.md).
- The `xdis-monitor` crate reconstructs the fleet from events and renders the queue, encode,
  fleet and log panes for `xdis2 monitor`. It shows
  per-task progress, live xs transfer counters, fleet telemetry, custom sensors and ETAs.
  It supports `--theme gradient`, `--on HOST`, `--kiosk` and `--replay FILE`. The queue CLI
  also shows live job and queue estimates when the coordinator is reachable.
- The key controls invoke the same fleet, queue and job subcommands available at the shell.
  Added job commands cover pause, resume, retry, reorder and the xq log. The monitor resolves
  remote targets through `hosts.toml` and reconnects to the event stream with backoff.
- Configured sensor commands run on their named agents with bounded execution time and
  output. A stand-in wall-power reading was sampled by the agent and delivered in the
  live monitor stream. The installation-specific wall meter and Radeon sensor commands
  still need verification on their real hosts.
- Replay snapshots cover 80×24, 125×40 and 200×60. A 125×40 pseudo-terminal rehearsal with
  an SSH stand-in changed a slot target remotely, survived coordinator shutdown in kiosk
  mode, and applied a drain command after reconnect. The monitor parent used 0.10% of
  one core over a ten-second idle sample in that rehearsal.
- A live kiosk display on Workstation1 showed both smoke-test queues, active encodes and all three
  hosts over a private SSH-forwarded coordinator socket. Workstation1's default environment still
  lacks a `hosts.toml` and cannot resolve `main` for a direct `--on main` connection.

### The monitor after its first live run (2026-12-13)

- The encodes pane lists only running and paused encodes and takes the left half, with the log on
  the right. Queued and failed jobs are no longer selectable there, so `r`, `[` and `]` are gone
  from the keys. `xdis2 job retry` and `job move` remain, and a queue's line counts its failures.
- Each queue has a second line with its frames and its bytes in and out (`QueueView::totals`).
- Every CPU of every machine is drawn while one cell each fits, which replaces G8.2's order of
  dropping detail. All bars are thin lines. A card's power is in `GpuStats`.
- `Screen` takes `Model::local`, what a monitor on the coordinator's machine reads for itself when
  the stream of an older coordinator or agent lacks power readings or queue totals.

### Publishing outside the coordinator's loop (2026-12-13)

- Publishing the first episode of the live run hashed and copied it in the coordinator's loop. No
  heartbeat was read meanwhile, and all three agents were dropped for about 7 s.
- Workers now do the file work (`publish::prepare` and `publish::commit`), and the loop writes the
  ledger between them (`daemon/publishing.rs`). The order of the commit intent is unchanged.
- Stopping a job gives up a copy in progress. Once the intent is recorded the job is published
  instead. A shutdown waits at most 5 s more, and the next start finishes or repeats the rest.
- `a_slow_publish_keeps_agents_online_and_can_be_stopped_and_resumed` holds a publish past the
  15 s grace with three agents connected.

### Phase 5 status (2026-12-11): remote mux and fleet rehearsal

- `[fleet] mux_host = "workstation1"` selects the collector and mux worker for new jobs. The ledger
  retains each job's placement across coordinator restarts. The collector prepares Opus audio,
  hardlinks its own outputs and verifies relayed artifacts before acknowledging them. The
  completed mux returns to the coordinator for receipt-backed publication. The restart test
  checks that verified chunk leases survive and the published job releases scratch on both hosts.
- `scripts/smoke.sh --mux-host workstation1 --bootstrap-agents` rehearses two isolated xq queues on
  the real fleet. The run verified 24 chunks across main (14), Workstation1 (7) and Windows WSL (3).
  Workstation1 collected all 24, hardlinking seven and receiving 17 through the coordinator. It also
  prepared and hardlinked both Opus tracks. Both muxes ran on Workstation1 and published on main.
  Each output decoded to 3,000 10-bit AV1 frames at 50 fps and one Opus track. The smoke runner
  accepts `--hosts` and `--config` for a pinned fleet setup and stages the matching agent and
  xs helper in private scratch when bootstrapping.
- The Fleet panel shows Linux `MemAvailable` against each host's configured `min_free_mib`
  and flags readings below that floor, including on Windows WSL.
- Detached leases include the kernel boot and PID namespace identity. A fresh namespace
  releases old running leases without consuming a retry and retains completed manifests.
  In an isolated rehearsal on Windows WSL, the agent retained the BestSource index and
  the verified 125-frame chunk at its original epoch. It released the interrupted lease
  and encoded its 100-frame replacement at the next epoch. Both chunks decoded cleanly.
  The whole WSL guest stayed up for the other running encodes.
- The coordinator records a notice after five minutes of continuous host outage and when a
  managed xq queue drains. It remembers both transitions across restarts. The matching xq
  daemon reports group activity even if the coordinator asks for a filtered set of jobs.
  Configured xq targets can receive `host-offline` and `queue-finished` rules. The queue test
  covers a restart, an untracked xq job that keeps the group busy, and delivery of the final
  notice through a local command target. A timed rehearsal restarted the coordinator after two
  minutes and delivered one outage notice at 300.470 seconds. See [docs/reference/events.md](docs/guides/monitor.md#notifications).
- `xdis2 add` can import existing legacy publications. It looks up resolved recipe snapshots in
  `$XDG_STATE_HOME/xcalibur/xdis/queue` (default `~/.local/state/xcalibur/xdis/queue`) and checks
  the matching `published.json` under the output's `.xdis/video` directory. Use the original
  output names, media settings and FFmpeg build for the import. `xdis2 add` probes the
  existing file and records its size and checksum with the original publication timestamp.
  The mixed-title test imports one episode and queues only the other. An isolated `xdis2 add`
  imported A Documentary S01E02 from its real receipt and recorded no xq job.
- A private `bin` directory staged the new binary as `xdis` and the legacy binary as
  `xdis-legacy`. Running `xdis-legacy run comics-avif` converted a test CBZ to an archive with
  an AVIF page. The `dekai.sh` check still needs the deployed script.
- The independent S01E02 parity encode is running in private scratch with the archived legacy
  settings. The legacy baseline has 305,468 frames, one Opus track and two subtitle tracks.
  A 300-frame pilot scored 94.340737 VMAF for both versions. A separate 3,596-frame comparison
  starting at frame 3,596 scored 94.065653 for each, using the new encode's first two verified
  chunks. The job resumed under a user service with those two leases intact after the original
  coordinator stopped. Windows WSL later reconnected, staged and indexed the source, and
  started encoding two chunks. Final episode publication and mux checks remain pending, along
  with the mid-encode WSL reboot, binary swap and post-title archival.
- The Python runner's title workflow has an equivalent here (2026-12-13), so a running title can
  move over. [docs/migrate-python-runner.md](docs/migrate-python-runner.md) has the steps.
  - `video.pixel_format`, `video.svt_av1_params` and `video.settings_tag`, `track_names = "clean"`
    and `subtitles.prefer_text`. They are left out of specs that don't use them, so older
    identities hold. The drama's encode's argv is pinned to its runner's.
  - One host indexes a source. The others wait, copy the index, and check its frames and rate
    against the plan. A failed copy or a wrong index is rebuilt on that host.
  - A source with missing presentation timestamps is accepted when every decode timestamp is on
    the frame grid. `frames.vpy` then gets the rate. Seasons 6 and 7 need this: BestSource
    reads S07E01 as 21.445 fps. AVC with a packet per field is counted by decoding.
  - `xdis2 migrate JOB.json` writes a recipe of the unpublished episodes from the receipts.
  - Checked with real files: a three-host run with the mux on Workstation1, where one index served all
    three hosts; S07E01 planned, indexed and partly encoded; a 150 s clip of S08E01 published.
    Plans for six published episodes agree with the files in frames, rate, format and track names.
    The drama itself has not been moved.
  - `ocr.py` reads each line with a neural recogniser (PP-OCRv5, `scripts/install-ocr.sh`) and
    checks it against Tesseract (2026-12-14). pgsrip put many subtitles in one picture and got
    about one in eight English ones wrong in one drama, mostly `|` for `I`. The mode is still called
    `tesseract`, so identities hold. Without the models, Tesseract reads alone.
  - Every task writes the scripts built into its `xdis2` to the scratch folder, so a script can only
    change with the binary. `scripts/repair-subtitles.py` reads published episodes again and
    replaces only the text tracks.
  - `scripts/style-subtitles.py` turns published text tracks into ASS that looks like Crunchyroll's
    (Roboto Medium, 4.5 px outline at 1080p), with the fonts in the file (2026-12-14). xdis2 itself
    still writes SRT; a `subtitles` setting for the style is not built.
  - Workstation1's `xs-rs` (git 53a2668ff8db) refuses this build's transfers, so `agent` and `xs` must
    both name the new `xdis2` there.

---

### G11.1 status (2026-12-15): HDR10 and HLG

- **What is kept.** A source with a PQ (`smpte2084`) or HLG (`arib-std-b67`) transfer is encoded
  in 10 bits with its range, matrix, primaries and transfer, and with its static metadata: the
  mastering display (SMPTE ST 2086) and the light levels (MaxCLL, MaxFALL). The planner reads them
  from Matroska's header or, as HEVC carries them, from the SEI of the first five pictures
  (`probe::first_frames`). They are frozen in the spec as `decision.hdr`, in ST 2086's own units,
  and are part of the video key, so an HDR chunk is never an SDR one.
- **How.** The encode gives FFmpeg `-mastering_display` and `-content_light` on its Y4M input:
  SVT-AV1 writes them as metadata OBUs in every chunk, and Matroska writes them in the track's
  colour element. `-vf setparams=…` tags the frames with the colour values, because FFmpeg takes
  primaries and transfer from the frames, and a Y4M frame has none. The concat mux copies the
  first chunk's header.
- **Checks.** Every chunk and the joined file must have the planned colour tags, mastering display
  and light levels, within the rounding of AV1's units (`Hdr::check`).
- **What is dropped, and why.** (Dolby Vision is kept since 2027-01-01: "G21.6 status".) The frame source is BestSource through `vspipe`, which passes
  pictures and no side data. Dolby Vision RPUs and HDR10+ records cannot reach the encoder that
  way, and SVT-AV1 through FFmpeg would need them per frame. So:
  - Dolby Vision 8.1, 8.4, 7.6 and 8.2 (an HDR10, HLG or SDR base layer) are encoded as that base
    layer. The RPU, and in profile 7 the enhancement layer, are dropped. Players show the HDR10
    picture with its static metadata, as a TV without Dolby Vision does.
  - Profile 5 (and any record with compatibility 0) has no such base layer: its IPT picture looks
    wrong without the RPU, so it is refused.
  - HDR10+ dynamic metadata is dropped; the HDR10 static metadata stays.
  - `plan` says it ("drops Dolby Vision profile 7.6 RPU and enhancement layer"), and the settings
    tag lists it as `hdr_dropped`.
  Carrying Dolby Vision over would need the RPUs read apart (`dovi_tool`), cut per chunk, made
  profile 10 and given to the encoder: legacy `xdis av1` does it by decoding with FFmpeg instead.
- **Pixels.** Nothing in xdis2 analyses pictures: deinterlacing is decided from the field order,
  and there are no previews. `frames.vpy` passes HDR frames unchanged; QTGMC only filters.
- **Tests.** Unit tests for the decision, the arguments and the checks; an end-to-end test on the
  fake tools (`an_hdr10_source_publishes_with_its_metadata`); and one on real tools
  (`a_real_hdr10_clip_keeps_its_tags_and_metadata`, run with `XDIS2_TEST_RUNTIME` set to a
  runtime bundle), in which a 10-bit HEVC clip with its metadata in SEI only goes through two
  chunks and the mux and is read back from the header and from the AV1 stream.
- **On a library file.** 12 s of a UHD remux (Dolby Vision 7.6, HDR10 at 4000
  cd/m², MaxCLL 2449, MaxFALL 959): the published file had BT.2020, PQ, limited range and the same
  mastering display and light levels, in the header and in the stream. SSIM Y 0.989 against the
  source over all 312 frames, at CRF 24, preset 6, 0.23× the source's size.

### G21.6 status (2027-01-01): Dolby Vision

- **The idea.** SVT-AV1 does nothing with an RPU but write it beside the picture. So the chunks stay as
  they are, in HDR10 or HLG, and the metadata is added when they are joined (`xdis-pipeline/src/dovi.rs`).
  The video key does not change: a published file without Dolby Vision gets it with `add --replace`, and
  nothing is encoded again.
- **How.** The mux task (1) reads the RPU NAL units of the source with FFmpeg's `filter_units`, without
  decoding, and puts them in the order of their times, as HEVC stores pictures in another order; (2) turns
  each into the ITU-T T.35 payload of AV1 with the `dolby_vision` crate, the library of `dovi_tool`;
  (3) copies the joined video through a small Matroska rewriter, which puts a metadata OBU before each
  frame and the `dvvC` record in the track's header; and (4) gives that file to the usual mux.
- **Profiles.** 8.1 becomes 10.1 and 8.4 becomes 10.4 with the same RPU. 7.6 becomes 10.1 as
  `dovi_tool`'s mode 2 does it: the enhancement layer is dropped, and for a full one (FEL) the mapping
  that was made for it too. 8.2, AV1 sources and QTGMC jobs lose it as before; 5 is refused.
- **Crop and height.** The active area in the RPU (level 5) moves with the picture.
- **Checks.** One RPU per frame, each with a valid checksum and the planned profile. The joined file is read
  again, and every frame must have exactly its payload; the header must say profile 10.
- **Where.** The mux runs on the coordinator for these jobs, as with a crop, because an older agent would
  leave the metadata out. Workers need no new version. The mux needs room for the video twice for a while.
- **On library files.** 260 frames each of three UHD remuxes (8.1, 7.6, 7.6 with a crop) in chunks of 5 s:
  FFmpeg's decoder found the metadata on every frame, equal to the source's in all fields for 8.1, and but
  for those of the enhancement layer for 7.6. Not seen on a Dolby Vision TV yet.

## 8. Not in v1

- HDR, target quality, ladders, comics and `xd` (G11).
- A native Windows agent. The Windows machine is its WSL guest.
- Hardware encoders.
- More than one coordinator, or queues that belong to other users.
- A web UI.

---

## 9. Decisions for the owner

1. **Names.** `xdis2/` and `xdis2` are working names. A different folder name costs nothing now.
2. **Grain.** One xq job per episode (this plan), or per title. Per episode is what lets xq
   reorder and lets lookahead be "two open jobs".
3. **Queue names.** An xdis queue is the xq group of the same name (this plan), or a prefixed
   one (`xdis.docs`) to keep xdis's groups apart from other xq work.
4. **Between queues.** Weighted shares with strict priority above them (this plan), or strict
   order only.
5. **Windows.** Is half the CPU still the limit? Today's run uses three chunks there.
6. **The monitor as a window.** Terminal first (this plan), a Blackbird window later (G8.6), or
   the window first.
7. **Where the mux runs by default.** The coordinator's scratch (this plan) or workstation1's NVMe,
   which the trials in `mux-trials/` were measuring.
