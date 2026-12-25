# Architecture

This document explains how xdis2 divides one video between several machines, why it is built as one coordinator
with small agents, and why it uses SVT-AV1, VapourSynth, SQLite and ssh and not their alternatives. It also says
what each choice costs. The [README](README.md) covers what xdis2 does, and the [quick start](QUICKSTART.md) how to
set it up.

[The layers](#the-layers) ·
[Cutting a video](#cutting-a-video) ·
[One coordinator](#one-coordinator) ·
[Leases](#leases) ·
[The scheduler](#the-scheduler) ·
[xq](#xq-for-the-queues) ·
[Moving bytes](#moving-bytes) ·
[The ledger](#the-ledger) ·
[Publishing](#publishing) ·
[The same tools everywhere](#the-same-tools-everywhere) ·
[The tools and libraries](#the-tools-and-libraries) ·
[What xdis2 adds](#what-xdis2-adds)

## The layers

```mermaid
flowchart TB
  U["xdis2 add, queue, job, monitor"]
  Q["xq: which episodes are open, and in what order"]
  C["Coordinator: plans, schedules, checks, publishes"]
  L[("Ledger: SQLite")]
  A1["Agent on this machine"]
  A2["Agent on workstation 1"]
  A3["Agent on workstation 2"]
  T["VapourSynth, BestSource, QTGMC → FFmpeg, SVT-AV1"]
  U --> Q --> C
  U --> C
  C <--> L
  C <-->|"pipe"| A1
  C <-->|"ssh: control + file copies"| A2
  C <-->|"ssh: control + file copies"| A3
  A1 --> T
  A2 --> T
  A3 --> T
```

The video work is done by tools that other projects use too: FFmpeg, SVT-AV1, VapourSynth and its filters. xdis2
decides what they run, on which machine, and whether the result can be trusted. xq and the copy engine come from
the same suite as xdis2, but stand on their own.

Two programs make decisions, and the line between them is sharp:

- **xq decides which episodes are open.** It knows about order, priority, pausing and retrying.
- **The coordinator decides which piece of which open episode runs on which machine, and when.**

## Cutting a video

An AV1 encoder gains little from more than a few threads. One encode cannot fill a 32-thread CPU, and it cannot
use a second computer at all. The way around both limits is to cut the video into pieces, encode them
separately, and join the results.

xdis2 calls a piece a *chunk*. It is 100 seconds long unless you change it. Three things decide whether the
joined file is as good as one that was never cut.

### Where the cut is

The obvious way to cut a video is to copy its compressed stream into several files. That can only be done
at a keyframe, so the pieces have uneven lengths, and the frames next to a cut can be lost or repeated. With
interlaced or badly muxed sources this goes wrong without an error.

A chunk is therefore always a range of frames of the **whole** file: frames 2,400 to 4,799, say.
[BestSource](https://github.com/vapoursynth/bestsource) makes that exact. It decodes the whole file once, writes
an index, and afterwards returns frame number *n* and no other.

**Sending only a part.** A worker does not need tens of gigabytes to encode a few of these ranges. For each chunk the
coordinator copies a *piece* out of the source, from a keyframe before the chunk to one after it. The piece is only
transport, and it does not decide what is encoded. With it go the hashes of the chunk's first two and last two frames,
taken from the whole file. The worker looks for the first two in the piece, checks the last two at the right distance,
and only then encodes. A lost or repeated frame moves the last ones, and the piece is refused. The job then uses whole
sources, and no attempt is lost.

We compared 24 pieces of two episodes, frame by frame, with the whole files, and all were exact. A piece was at most 8 %
larger than its chunk. Chunks with QTGMC, with a filter script of your own or from files with misread timestamps are
encoded from the whole source, because that check would not be enough or has not been done.

**What it costs.** Somebody has to read the whole file once before the first chunk can start, and the coordinator cuts
every piece. Where workers need whole sources, one machine builds the index, and the others get a copy of it, which is
a megabyte or less.

### What the filters see

Deinterlacing with QTGMC looks at the frames before and after the one it is working on. If each chunk were
its own file, the filter would see nothing beyond the cut, and the picture would change there.

The filters run on the whole clip, and the cut comes after them. A chunk's first frame is filtered with its real
neighbours, although another machine encodes those.

**What it costs.** The frames around a cut are decoded and filtered twice.

### What the encoder aims for

With a target bitrate, the encoder spends bits where the film needs them, and needs to know the whole film to do
so. Chunks cannot share such a budget.

xdis2 encodes at constant quality (CRF) only. Every chunk aims for the same quality, so there is no budget
to share. A keyframe is due every 10 seconds anyway, and a 100-second chunk ends where one would be, so by default a
cut does not add a keyframe.

**What we give up.** There is no exact file size and no two-pass encoding. `--vmaf` and `--max-size` find a CRF from
samples before the encode starts, and all chunks then use it. If you set encoder options of your own,
the encoder also picks its keyframes, and each chunk then starts with one that it might not have needed.

### The alternatives

| Method | Strengths | Why not here |
|---|---|---|
| **Frame ranges of the whole source** | Exact to the frame; filters see across a cut; every chunk has a known length | *Used* |
| Copying the stream into pieces, and encoding those | Simple; nothing to index | Cuts only at keyframes, and can lose or repeat frames there. xdis2 uses pieces for transport, and checks them |
| Cutting at scene changes | A keyframe belongs at a scene change, so a cut there costs nothing | Needs another pass over the video first; chunks of very different lengths are harder to share out |
| One file per machine | Nothing to cut or join | The last episode of a season runs on one machine while the others wait. Available as `schedule = "files"` |

We checked the result against the Python program that xdis2 replaces, which had encoded a television series in the
same way. Over a 300-frame sample and a 3,596-frame sample, both programs' output had the same VMAF score to six
decimal places (94.340737 and 94.065653).

## One coordinator

The coordinator is one process for one user, on the machine that holds your videos. Systemd can start it when
something connects to its socket, and `xdis2 job run` starts it if it is not there.

It starts one **agent** per machine. A remote agent is `ssh workstation1 xdis2 agent --stdio`, the local one is an
ordinary child process, and both speak the same protocol over a pipe. There is no port to open, no account
to make and no service to install on the workers. Who may connect is decided by ssh.

An agent does little on its own. It runs the task it is given, reports progress, samples the machine's load and
temperatures, and refuses work when memory is short.

The protocol is one JSON object per line. Its messages are small and few, a log of them can be read without a tool,
and the same types are used on both ends. Both sides state the protocol's version first and stop if it differs.

| Design | Strengths | Why not here |
|---|---|---|
| **One coordinator, agents over ssh** | One place knows everything; nothing to install but a binary; uses the access you already have | *Used* |
| No coordinator: jobs share the machines through a lock table | One program fewer | Two episodes cannot see each other's work, so nobody fills the gap when one runs out of chunks |
| A message broker (RabbitMQ, NATS) | Durable queues; many consumers | A server to run and secure. It delivers messages, but the decisions remain to be made |
| A cluster manager (Slurm, Kubernetes) | Scales to thousands of machines; handles failures | Takes over every machine, and knows nothing of sources, indexes or frames |

**What we give up.** There is no second coordinator. If that machine is off, no new work starts and nothing is
published. Encodes that are already running on other machines finish, and wait to be collected.

### It survives its own death

Encodes run for minutes, and connections drop. If an agent's tasks were its children in the usual sense, a lost ssh
session would stop them all.

The agent starts every task as a **detached** process, in a session of its own, and writes down what it
started in the scratch folder. When the ssh connection ends, the agent ends, and the encode goes on. The next
agent on that machine reads the list, sends it to the coordinator, and the work continues where it was.

A process number alone is not enough to recognise a task, because numbers are reused. The record also holds the
process's start time and the identity of the boot, and of the WSL instance where there is one. After a
restart, an old record can never be mistaken for a live process.

We tested this with three real machines: we killed the coordinator while each of them was encoding. The new one
adopted all three encodes, retried nothing and published the file.

## Leases

When a machine goes silent, the coordinator cannot know whether it has crashed or only lost its network. If it
waits, work stops. If it does not, two machines may encode the same chunk, and the slower one may
overwrite the result of the faster.

Each time a chunk is handed out, its *epoch* number goes up. Job, task and epoch together are the **lease**.
Every message about the chunk carries it.

```mermaid
sequenceDiagram
  participant W1 as workstation 1
  participant C as coordinator
  participant W2 as workstation 2
  C->>W1: encode chunk 14, epoch 1
  Note over W1,C: the network drops
  Note over C: 15 seconds without a connection
  C->>W2: encode chunk 14, epoch 2
  W1->>C: I am back, still running chunk 14, epoch 1
  C->>W1: cancel epoch 1
  W2->>C: done, epoch 2
  Note over C: checks it and keeps it
```

- **Within 15 seconds**, the machine keeps its leases, and a short break in the network costs nothing. After
  the coordinator itself restarts, it waits up to a minute.
- **After that**, its chunks go back to the pile with no mark against them. A lost connection is not a failed
  attempt.
- **A late answer** with an old epoch is ignored, whatever it says.

### Failures that are failures

When a task itself fails, what happens next depends on why:

| Failure | Example | What happens |
|---|---|---|
| Transient | The disk was full | Up to 5 attempts, with a growing pause between them |
| Deterministic | The chunk has the wrong number of frames | 2 attempts, the second on another machine if there is one |
| Capability | A tool is missing on that machine | That machine is left out for this chunk, and the others are tried |
| Refused | Not enough free memory | The chunk waits. This is not an attempt |

When the attempts or the machines run out, the episode fails, with its reason, and the rest of the queue carries
on. Its finished chunks are kept for `xdis2 job retry`.

## The scheduler

The scheduler is one function. It takes a description of the whole fleet and returns a list of things to do:

```rust
pub fn plan(state: &State) -> Vec<Action>   // Assign, Stage, Index or Cancel
```

It does not read a clock, open a file or talk to a machine. The coordinator builds the description, calls the
function and carries out the list, several times a second.

We chose this because a scheduler's mistakes are hard to find in a running system. They need three machines, a
full disk and a bad moment. Here a test builds that moment directly. A simulation also runs 2,048 made-up fleets
through random failures and changes in free memory. It checks that no chunk is given out twice, that no machine
gets more than it can hold, and that every fleet finishes its work.

**What it costs.** The whole description is built again for every pass, although little has changed. With a handful of
machines and a few hundred chunks, that takes no time worth measuring. With thousands of machines it would.

Its rules, in order:

1. **Stop** what belongs to stopped jobs.
2. **Finish what is open.** Within a queue, the earliest open episode gets every free slot that it can use, then the
   next one. Episodes are finished one after another, not all at the end.
3. **Use what is left** for the audio and subtitles of episodes that are still waiting.
4. **Copy and index** the sources that will be needed next, so that a new episode starts encoding at once.

Between queues, the higher priority always goes first. Equal priorities share by weight, measured in the
time their chunks really used.

### Memory

Running out of memory does more harm than an idle slot: the kernel kills the encode, or something of yours. A chunk
is expected to need 1.6 GB, or 3.5 GB with deinterlacing.

A new encode does not use its memory at once, so free memory looks fine for the first seconds after a
start. xdis2 therefore counts everything it started in the last six seconds as if it were fully grown. It also
keeps the amount that you reserved for yourself (`min_free_mib`). The rule is applied twice: by the
coordinator when it plans, and by the agent, with fresh numbers, when the chunk arrives.

## Changing the fleet while it runs

A computer that encodes is often somebody's desk. So its limits can change at any time, and a chunk that runs must
survive that.

Each limit comes from several places: the file, the clock, whether somebody uses the machine, a command by hand, and heat
or power. They are not mixed. Each one is put on top of the one before, always from the start:

```mermaid
flowchart LR
  A["hosts.toml"] --> B["the hours of<br>its schedule"] --> C["somebody<br>uses it"] --> D["your command"] --> E["heat and power"] --> F["what counts now"]
```

So when a reason ends, nothing has to be restored: the same sum without it gives the right value.

Cores, priority and the share of the processor change for running chunks. Slots and memory count for the next chunk,
because taking them away would throw work away. A pause stops the processes where they are.

**What it costs.** A paused chunk keeps its memory, and the episode may have to wait for it. A limit on heat reacts to a
reading, so the machine is above it for a moment first.

*Tests:* `live_limits_reach_a_running_encode`, `a_machine_follows_its_schedule`,
`a_machine_steps_back_for_other_programs`, `a_paused_host_keeps_its_chunk_until_it_resumes_or_gives_it_back`.

## xq for the queues

Episodes need an order, priorities, pausing, start times and retries. [xq](../xq/README.md), the job queue of
this suite, already has them. So one published file is one xq job, and a queue in xdis2 is a group in xq.

The xq job is a small client that connects to the coordinator and waits. It says "this episode is open" for as
long as it lives. If you stop it in xq, the episode stops. If the coordinator is away, the client exits
with a code that tells xq to try again.

| Design | Strengths | Why not here |
|---|---|---|
| **xq holds the episodes, xdis2 the chunks** | One queue for encodes and everything else you run; each side does what it knows | *Used* |
| xdis2 has its own queue | One program fewer to install | Builds xq a second time: order, pausing, retries, notifications and their commands |
| xq holds the chunks too | One scheduler | xq would need to know about sources, indexes and memory on other machines |
| One xq job per season | Short list | One failed episode fails the season, and episodes cannot be reordered |

**What we give up.** Every command that moves or pauses an episode involves two programs. If they disagree, or
xq is not running, the coordinator has to notice and say so.

## Moving bytes

A source can be tens of gigabytes. By default a worker gets a [piece](#where-the-cut-is) of it for each chunk, one chunk
ahead for each slot, and deletes it when the chunk is done. Where whole sources are needed, xdis2 copies them to a fast
disk on each machine before the episode's turn comes, and keeps them until that disk gets full.

The copies are made by the engine of [xs](../../xs/README.md), which is built into the program. Sources and
results travel in batches and not one by one, because many small transfers would each pay for a new start. Every
file that arrives is compared with a hash made where it came from.

Copies run outside the coordinator's loop. A slow disk or a slow network delays that copy, and nothing else.

| Method | Strengths | Why not here |
|---|---|---|
| **Copy each chunk's piece to the machine's disk** | Least to copy; needs only ssh; reads are local; the network can fail during an encode | *Used* |
| **Copy whole sources** | The same, and always possible | *Used* where a piece is not, or with `staging = "whole"` |
| A network share (NFS, SMB) | No copies; no space needed on the workers | Every chunk decodes over the network, and if the share stops, so do all encodes |
| Sending decoded frames | The worker needs neither source nor filters | A 1080p frame is about 3 MB, so one busy machine fills a gigabit network |

If you already have a share, set `library` for a machine, and it reads sources there without copying.

**What it costs.** With pieces, the coordinator's disk and network do most of the work. With whole sources, every machine
needs disk space for about four of them. Old copies are deleted, oldest first, when free space falls below a limit that
you can set.

## The ledger

Everything that must survive a crash is in one SQLite file: the queues, the episodes, every chunk's state, which
machine has which source, and the last 10,000 events. The [monitor](docs/guides/monitor.md) is only a reader of that event
stream, which is why it can show the same screen from another machine.

States can only change in ways that make sense. The ledger refuses every other change, so a mistake in the
coordinator becomes an error and not a wrong record:

```mermaid
stateDiagram-v2
  direction LR
  [*] --> planned
  planned --> leased: given to a machine
  leased --> running
  running --> returned: the file is back
  returned --> verified: it was checked
  running --> planned: lost, or to be retried
  running --> failed
  verified --> [*]
```

A chunk is *verified* only when its codec, pixel format, frame rate and start time are right and it has exactly the
planned number of frames.

### What counts as the same work

A chunk is kept under a key made from everything that shaped it: the source file, the quality settings, the
filters, the frame range, the FFmpeg version and xdis2's own filter script. Change the CRF, and the old chunks
no longer match. Rename the episode or choose other subtitles, and they still do, so nothing is encoded again.

### Why SQLite

| Store | Strengths | Why not here |
|---|---|---|
| **SQLite** | One file; transactions that survive power loss; nothing to run | *Used* |
| PostgreSQL | Many writers; access from other machines | A server to run. There is only one writer here |
| Files in folders | Easy to look at | "Mark the chunk as checked *and* record its file" is two writes, and a crash can fall between them |

### Copies of the ledger

The ledger is one file on one disk. The coordinator copies it once a day. A copy is always older than the ledger, so each
published file is also written to a list beside the copies. A restored ledger reads that list, compares each file with
its checksum, and takes over those that fit.

**What it costs.** Titles that were added after the copy have to be added again, and unfinished chunks from that time are
encoded again.

*Test:* `a_restored_ledger_finds_files_published_after_the_copy`.

### Moving it to another machine

There must never be two coordinators, and a connection can break at any moment. The old one stops first, and marks its
ledger as moved. Then the other machine gets the ledger and the checked chunks, and takes over in one step. A coordinator
whose ledger is marked does not start.

**What it costs.** If the connection breaks just before the last answer, neither side can know whether the move is done.
Then nobody coordinates, until you repeat the move or take the ledger back. Running chunks carry on meanwhile.

*Test:* `the_coordinator_moves_to_another_machine_while_a_chunk_runs`.

## Publishing

The last step is the most dangerous: a file appears under its real name in your library. If the coordinator dies at
this moment, there must not be half a file, or a finished one that nobody remembers.

1. The joined file is checked against the plan and the source: tracks, chapters, frames and frame rate.
2. It is put beside its final place under a temporary name, and forced to disk.
3. The ledger records what is about to happen.
4. The source is checked once more. If it has changed since the start, nothing is published.
5. The file gets its real name, in one step that **fails if the name is taken**.
6. The temporary name is removed, and the ledger records the result.

After a crash at any point, the next start reads the record from step 3 and either finishes the job or undoes it.
One of the tests sets up what a crash would leave after each step, and checks that the next start puts it right.

xdis2 never writes to a source, and it never deletes a file that is in the output folder. If you want a new version of
an episode that xdis2 published, add it again with `--replace`: the new file takes the name when it is done and checked,
and the old one goes to the trash or to the folder of `--keep-old`. A file that xdis2 did not publish, or that changed
since, stays.

## The same tools everywhere

Two versions of an encoder give different pictures at the same setting. If each machine used its own, the picture
would change every 100 seconds.

So the tools are one folder, the *runtime*: FFmpeg, VapourSynth, its plugins and their Python. Each file is
hashed, and all the hashes together give a fingerprint. A machine whose fingerprint or FFmpeg version differs
from the coordinator's gets no encodes, and `xdis2 fleet` says why. `xdis2 runtime push` sends the folder to a
machine, checks it there, and only then switches to it.

**What we give up.** The machines must be of one type, for example all x86-64 Linux. A package update does not
bring a newer encoder. That takes a new runtime on every machine. And the parts of a runtime cannot be downloaded
yet, so xdis2 [cannot be set up from a fresh copy of the repository](README.md#status).

| Method | Strengths | Why not here |
|---|---|---|
| **One hashed folder** | Works without root; easy to compare; old versions can stay | *Used* |
| Each distribution's packages | No work; gets security updates | Versions differ between machines, and change when one is updated |
| Containers | Also fix the system libraries | Need a container engine on every machine, WSL included |

## The tools and libraries

### The encoder

| Encoder | Strengths | Why not here |
|---|---|---|
| **SVT-AV1** | Good quality at practical speeds; grain synthesis; actively developed | *Used* |
| libaom | The reference; best compression at its slowest settings | Much slower for the same quality |
| rav1e | Written in Rust; simple to build in | Slower, and developed less |
| Graphics cards (NVENC, AMF, QSV) | Many times faster | Bigger files for the same quality, and different cards give different pictures |

Supporting only one encoder is a choice. Each further one would need its own settings, checks and comparisons.

### The frames

| Reader | Strengths | Why not here |
|---|---|---|
| **BestSource in VapourSynth** | Built for exact frames, at the price of reading everything first; runs QTGMC | *Used* |
| FFMS2, L-SMASH Works | Faster to index; widely used | Exact on most files. A wrong frame at a cut would be visible only to the person watching |
| Seeking with FFmpeg | Nothing else to install | Seeks to a time, not a frame. QTGMC is not part of it |

### Picture subtitles

Blu-ray subtitles are pictures. They can be copied, or read as text with two different programs: a neural network
(PP-OCRv5) and Tesseract. Where the two differ, a set of rules picks one. Without the network's files, Tesseract
works alone.

### Rust

The encode path that xdis2 replaces was mostly Python: threads that started ssh commands and kept their state in
JSON files. Its pipeline was right and is kept. Its scheduling had no tests, and an encode was lost whenever the
program that started it ended. In Rust, a message or a state is a type with a fixed set of cases, and the compiler
lists the places that forget one. One program file also contains the coordinator, the agent and the copy engine, so
a worker needs nothing else of ours.

The unsafe parts of the language are forbidden in eight of the nine crates. The ninth has one exception, for a
socket that systemd hands over.

## What xdis2 adds

The encoder, the filters and the database are other people's work. These parts are ours, and each of them can
ruin a season if it is wrong:

| Part | What it must get right |
|---|---|
| Planning | Refuse a file that cannot be encoded correctly, before anything starts. Variable frame rates and Dolby Vision without a base layer are refused; HDR10 and HLG keep their metadata, and dropped Dolby Vision or HDR10+ is named |
| Cutting | Every frame is in exactly one chunk |
| Scheduling | No chunk is handed out twice, no machine gets more than it can hold, and no slot stays empty without a reason |
| Leases | A result from the past is never used |
| Checking | Nothing is trusted because a program ended without an error |
| Publishing | A crash at any moment leaves either no file or the whole file |
| Keeping | Finished work is never done again, and work that no longer matches is never reused |

The code is laid out along the same lines. [CONTRIBUTING](CONTRIBUTING.md#where-do-i-change-) says what each crate is for.

## Read more

- [plan.md](plan.md): the design in detail, what was rejected, what is left, and the measurements behind this page.
- [docs/reference/events.md](docs/reference/events.md): the event stream.
- [xq](../xq/README.md) and [xs](../../xs/README.md): the job queue and the copy engine.
