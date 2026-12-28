<div align="center">

<img src="assets/icon.png" alt="xdis" width="128" height="128">

# xdis

**Distributed, resumable batch runs across your own machines, over plain ssh.**

[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-DC143C?style=flat-square)](../../LICENSE-MIT)
[![Rust](https://img.shields.io/badge/rust-stable%20·%202021-DC143C?style=flat-square&logo=rust&logoColor=white)](https://www.rust-lang.org)
[![Platforms](https://img.shields.io/badge/platforms-Linux%20·%20macOS-2b2d33?style=flat-square&logo=linux&logoColor=white)](#requirements)
[![Transport](https://img.shields.io/badge/transport-ssh%20%2B%20xs--rs-2b2d33?style=flat-square&logo=gnubash&logoColor=white)](#how-bytes-move)
[![State](https://img.shields.io/badge/state-SQLite%20WAL-2b2d33?style=flat-square&logo=sqlite&logoColor=white)](#fault-tolerance)
[![TUI](https://img.shields.io/badge/TUI-ratatui-2b2d33?style=flat-square)](https://ratatui.rs)
[![Status](https://img.shields.io/badge/status-in%20production-8cff2e?style=flat-square)](#status)

<img src="assets/demo.gif" alt="The xdis live view: a run's progress, and a btop-like panel for each machine with per-core load, clocks, temperatures, memory, network and disk" width="100%">

</div>

---

xdis spreads a large batch job over every machine you own. One machine runs the **coordinator**: it
holds the files and the run's state. Every machine, the coordinator's own included, runs **workers**
that do the work. A run can be stopped at any moment and continued later, and no input is ever left
half-replaced. Remote workers need only ssh access: no daemon, no open port, no shared filesystem.

Its first job converts comic archives (CBZ/ZIP) from JPEG and PNG pages to AVIF. It also runs any
per-file command, such as ffmpeg, through a job file. And `xd` is a distributed work-alike of
`fd -x`.

## Why

A 28,858-archive manga library needed converting to AVIF in place. The first tool,
[`czbtoavif`](czbtoavif.rs), ran on one 16-core machine, and it worked. But it had limits:

- **A second machine sat idle.** A 12-core box one switch away did nothing for days.
- **The archive was the unit of work.** One 1,200-page book occupied a single job while the other
  cores finished their small books and waited.
- **An interruption cost work.** A reboot, a dropped ssh session or a Ctrl-C threw away pages that
  had already been encoded.
- **Nothing to look at.** There was no clear view of what each machine was doing, how hot it ran or
  how much was left.

The output also had to stay byte-identical to czbtoavif's, whichever machine encoded a page. Two
hosts with slightly different encoder builds would otherwise produce a library that differs from
book to book, with no record of which is which.

xdis was built to fix all four limits and keep that guarantee.

## How work is distributed

```text
                     coordinator (holds the library)                                 other machines
┌──────────────────────────────────────────────────────────────────────┐        ┌───────────────────────┐
│ xdis run …                                                            │  ssh   │ xdis worker --stdio   │
│                                                                       │◄──────►│   slots × N           │
│   scan ─► ledger (SQLite) ◄─► scheduler ─► live view                  │ NDJSON │   avifenc / ffmpeg …  │
│              ▲                  │                                     │        │   private scratch     │
│              │        plan: archive → page chunks (tasks)             │ xs-rs  │                       │
│              │                  │                                     ├───────►│   in/  (pushed tasks) │
│      finalize: pack, verify,    ▼                                     │◄───────┤   out/ (results)      │
│      atomic commit ◄── pull ◄── leases to workers                     │        └───────────────────────┘
│                                 │                                     │        ┌───────────────────────┐
│                                 └─► local worker (child process) ─────┼───────►│ … as many as you list │
└──────────────────────────────────────────────────────────────────────┘        └───────────────────────┘
```

### Units, tasks and slots

- A **unit** is what gets published: one archive, or one media file.
- A **task** is what a worker runs. A comic archive is split into chunks of pages (12 by default,
  `--chunk-pages`), so the pages of a single large book spread over every machine at once. A per-file
  job is one task per file.
- A **slot** is one task running on a worker. Each encoder runs single-threaded, so a worker with 24
  slots runs 24 encoders side by side. By default a remote worker has one slot per CPU thread, and
  the coordinator's own worker has two fewer, to leave room for packing and verification.

### The scheduler

The coordinator is the only process that reads or writes the library. Workers only ever touch their
own scratch directory. Between them:

1. **Opening units.** Archives are opened (planned, and their pages extracted into task
   directories) ahead of the encoders: until there is enough work to fill every worker's queue plus
   two more tasks per slot, and never more than `--open-units` archives at once. Planning reads whole
   archives from the library's disks, so it runs well ahead. Staging stays bounded however large the
   library is.
2. **Handing out tasks.** Tasks go out earliest unit first, so the oldest open archive finishes, and
   is published, first. Work is pulled by free slots, not pushed by a fixed split. A fast machine
   simply takes more tasks, and a machine that joins late or comes back from a reboot starts taking
   work at once. When tasks are scarce, remote workers are filled to their slots first, since a push
   takes seconds and the local worker can start a task at once.
3. **Prefetching.** Each remote worker keeps a queue on its own disk: 3 × its slots of tasks pushed
   or queued (24 running and 48 waiting on a 24-slot machine), so its encoders never wait for the
   network or for the next archive to be planned. A task's deadline starts when it starts running. Ready tasks are batched, up to 32 per transfer, with at most
   two pushes and two pulls in flight per worker.
4. **Leases.** Every task a worker holds is a lease: task, session and epoch. Workers heartbeat
   every 5 s. A worker that misses three heartbeats, or whose channel closes, loses its leases, and
   those tasks go straight back to the queue for the others. A late reply carrying an old epoch is
   ignored, so no task is ever counted twice.
5. **Retries.**
   - A *transient* failure, such as a full disk or a deadline, is retried up to 5 times with
     backoff.
   - A *deterministic* failure, such as a bad page, is retried once, on a different worker if there is
     one.
   - A *capability* failure, such as a missing tool, routes the task only to workers that have that
     tool.
   - A lost session never counts as an attempt.
6. **Reconnecting.** A dead ssh worker is restarted with backoff, from 5 s up to 60 s. Its fingerprint
   is checked again before it gets new work.

The machines are listed in one config file. Two machines or ten, it works the same way: add a
`[[worker]]` block.

```toml
# ~/.config/xcalibur/xdis.toml (an existing ~/.config/xdis/xdis.toml is read until this exists)
[coordinator]
xs_rs_path = "~/.local/bin/xs-rs"
cores = 8                 # keep xdis to 8 physical cores here; the rest stays free for you

[[worker]]
name = "local"
kind = "local"            # slots: automatic (CPU threads − 2)

[[worker]]
name = "apollo"
kind = "ssh"
host = "apollo"           # an address or an ~/.ssh/config alias; slots: automatic

[[worker]]
name = "mac"
kind = "ssh"
host = "192.168.2.1"
scratch = "~/.cache/xdis"
```

`cores` pins the coordinator, its local encoders, packing and transfers to whole physical cores, one
L3 cache group (CCD) at a time. A desktop can convert a library and stay responsive.

A worker also makes room for xq's jobs: while one has reserved cores on that machine
(`xq --needs cores=8`), the worker runs on the rest, and takes them back afterwards.

### How bytes move

- **Control** runs over `ssh <host> xdis worker --stdio`: newline-delimited JSON on the ssh
  channel. The coordinator's own worker is the same binary, started as a child process with pipes.
- **Data** moves with xs-rs, an rsync work-alike: its engine (`xs-engine`) runs inside xdis, one transfer
  per batch of files, to the `xs-rs` installed on each worker. Every transfer starts on the coordinator, which pushes task inputs and pulls results. The
  local worker reads and writes staging directly, with no copy.
- Returning a finished whole-file result does not occupy an encode slot. The worker can start its next
  file while the previous output transfers back. Both files still count toward scratch usage.
- Each ssh worker gets a private ssh config with its own control master, `BatchMode` and strict
  host keys. Connections are reused, and nothing ever prompts.
- Every pulled file is checked against the worker's manifest (size and xxh3-128) before it is
  trusted. A mismatch is retried and never published.

### Identical output on every machine

Each worker reports a **fingerprint** when it connects: the xdis build, the path, version and build
of every tool, and the hash of a calibration encode. If a worker differs from the run's baseline, the
coordinator stops and asks before giving it work. Other workers keep running while it waits. Answer
in the live view, or pass `--accept-mismatch <ID>` or `--exclude-worker <NAME>`. A library converted
by three machines is as consistent as one converted by one.

## Fault tolerance

| Event | What happens |
|---|---|
| **Ctrl-C** once | Drain: no new work starts, tasks in flight finish, and finished archives are published. |
| **Ctrl-C** twice | Abort within 5 s: transfers and encoders stop on every machine. |
| **Ctrl-C** three times | Exit at once with code 20. The ledger is consistent at every instant. |
| Coordinator crash or reboot | Rerun the same command. Every finished chunk was kept on disk, so nothing is encoded twice. |
| A worker vanishes | Its leases expire after 15 s and its tasks go to the other machines. |
| Crash mid-publish | Every replacement goes through a commit intent: fsync the new file, record it, recheck the source, rename, fsync the directory. On restart, each intent is either completed or rolled back. |
| Source changes mid-run | The source is rechecked before the rename. A changed source is never overwritten. |
| A file that cannot convert | Its archive fails as a whole, and is recorded by xxh3 in `xdis failures`. Later runs skip it unless you pass `--retry-failures`, and exit with 1 while it is there. |

The run's identity is its job, input, output and options. Run the same command again, and it
resumes.

## The live view

Run in a terminal, xdis draws a full-screen view with [ratatui](https://ratatui.rs): shades
of grey on black, crimson pip-style bars for progress and activity, and temperatures on a green
to red scale. It shows:

- **The run.** Elapsed time, ETA, a progress bar, archives settled and failed, pages encoded, and
  bytes before and after.
- **A btop-like panel per machine:**
  - CPU history, green when light to red when full, with package power (where RAPL is
    readable), load averages and pressure stall for CPU, memory and I/O;
  - a meter and clock for every core, with the cores xdis may use in green;
  - temperatures for the CPU and its dies, GPU, NVMe drives, memory and NIC;
  - memory, page cache, ZFS ARC and swap;
  - network and disk rates, with the busiest interface and disk;
  - xdis's own load: busy slots, the cores it may use of the machine's, pages per minute, push
    and pull rates.
- **The open archives**, each with its encoding progress, a green packing bar, how much smaller
  its pages have come out so far, and its phase; and a scrolling log, where each converted archive
  says how much it saved.

**Keys.** ← and → (or Tab, or 1 to 9) choose a machine; ↑ and ↓ (or + and −) give it a physical
core more or fewer. The worker moves itself and its running encoders to the cores chosen, and its
slots follow (its threads, less what it kept free at the start). On this machine the coordinator,
packing and transfers move too. Running encodes are not stopped when slots shrink; the change
lasts for this invocation, and is given again to a worker that reconnects. Ctrl-C still drains.

On a pipe or under systemd, it prints one summary line every 10 s instead. Every run also writes a
timestamped log to `logs/` beside the ledger (`~/.local/state/xcalibur/xdis/logs/`, or
`~/.local/state/xdis/logs/` while the ledger is still there).

## Quick start

```sh
# Build
cargo build --release
install -m755 target/release/xdis target/release/xd ~/.local/bin/

# Check every worker: reachability, tools, fingerprints, a push and pull over ssh
xdis doctor

# Convert a library in place, on every machine in the config
xdis run comics-avif --in-place ~/comics

# …or write the converted archives somewhere else
xdis run comics-avif --output /srv/comics-avif ~/comics

# Any per-file command, from a job file (see docs/job.example.toml)
xdis run command --job av1.toml --output /srv/av1 ~/videos

# A distributed fd -x: fd finds the files here, and the commands run everywhere
xd -e mkv -x ffmpeg -i {} -c:v libsvtav1 -crf 30 {.}.av1.mkv
xd --xd-files list0 -x gzip -f {}    # the paths in a file (- is stdin), each ended by a NUL
```

| Command | Purpose |
|---|---|
| `xdis run comics-avif` | Convert the JPEG and PNG pages of CBZ/ZIP archives to AVIF, byte-identical to czbtoavif. |
| `xdis run command` | Run a command from a job file on every matching file, one task per file. |
| `xdis av1` | Split a single video into verified AV1 chunks and encode it locally and on optional SSH hosts. |
| `xdis ladder` | Encode frame-aligned renditions on the fleet, then publish HLS and/or DASH. |
| `xdis report FILE` | Read the per-scene quality and CRF report for a published AV1 video. |
| `xdis runs` / `xdis status` | List runs, or show a run's progress from the ledger, also while it runs. |
| `xdis failures` | List files that failed, with their xxh3, kept for processing later. |
| `xdis doctor` | Reach every worker: fingerprints, differences, and a test transfer. |
| `xdis clean` | Remove a finished or abandoned run's staging, and its scratch on remote workers. |
| `xd` | `fd -x`, with the commands spread across every machine. |

### Encode one video on multiple machines

```sh
xdis av1 --host neo.local --crf 30 --preset 4 --output ~/av1 video.mkv
```

Add `--host` again for each SSH worker. The coordinator also encodes chunks. Every host must
report the same version from `ffmpeg -version` and provide the encoder selected for the source.
Most sources use `libsvtav1`. HDR10+ uses `libaom-av1`. Use `--ffmpeg` and
`--remote-ffmpeg` for matching builds outside `PATH`, and `--ffprobe` for the coordinator's probe.
Encoding settings are passed identically across hosts. Chunks are allowed to have different
bitstreams on different CPUs. Only compressed video crosses SSH, and no `xdis` or `xs-rs` binary
is needed on these AV1 workers.

Use **weighted slots** to control how many chunks each machine runs. For example:

```sh
xdis av1 --host neo.local --local-slots 8 --host-slots neo.local=5 \
  --cpus-per-task 2 --crf 30 --preset 4 --output ~/av1 video.mkv
```

Each video chunk reserves two slots in this example. The coordinator can run four chunks and
`neo.local` can run two, with one slot left over. A budget smaller than one chunk is an error.
Without a slot budget, each machine still runs one chunk at a time. These are scheduling budgets,
not OS CPU limits. They do not change `--lp`, CRF, preset or any FFmpeg argument. The AV1 dashboard
reports running chunks and reserved slots separately. Changing budgets does not invalidate verified
chunks.

For a remote worker that waits on source transfers, add `--host-prefetch windows=4` alongside
`--host windows`. That starts one background uploader and caps the extra staging at four chunks,
including the upload in progress. Buffered chunks do not take encoding slots or change any
FFmpeg settings. Leave room for their compressed inputs in the worker's scratch filesystem,
especially if it is backed by RAM. Encodes can still wait for results to return or be verified.

Outputs are new `.av1.mkv` files. Opus audio encodes alongside the video chunks on the coordinator
(`--audio copy` keeps the source audio). The mux copies chapters, metadata, subtitles and attachments.
Rerunning after interruption reuses verified chunks under `OUTPUT/.xdis/av1`. After a successful run
you can remove that cache to reclaim space. `--dry-run` previews the split without contacting hosts.
Pass `--estimate-fps` with a measured fleet rate to get an encode-time estimate. The preview doesn't
guess an ETA without one.
The pipeline accepts progressive, constant-frame-rate 4:2:0 video with a zero-start timeline.
It refuses VFR, interlacing and edit lists instead of changing the timing during the encode.

While encoding, **open videos** shows the chunk timeline, each active chunk's host and FPS, and a
fleet FPS and encode ETA calculated from frame reports. An encode ETA is not a mux or verification
estimate. Watch another terminal with `xdis view --file ~/av1/.xdis/live-av1.json`, using the actual
output directory. `--progress=json` writes the same frame counts and chunk states to stderr as
NDJSON. The published file paths stay on stdout.

### Batch video scheduling

Both `xdis av1` and `xdis ladder` default to `--schedule auto`. A batch of two or more input
files, including files found in a source directory, is scheduled **by file**. Each file's video
chunks and renditions stay on one assigned host while other hosts work on other files. Ladders
still use aligned segments internally, and the coordinator still muxes or packages the result.
Each active file reserves `--cpus-per-task` slots on its assigned host. Increase the host's
slot budget to run more files there at once.

A single input defaults to sharing its chunks across the fleet. Use `--schedule chunks` to
force that behavior for batches, or `--schedule files` to assign even a single input to a
single host. The FFmpeg version and per-rendition encoding arguments still have to match.

To do the input work before an encode, run `xdis av1 --prepare-only --output DIR SOURCE…` with
the same chunking options and FFmpeg build you intend to use later. This scans and stream-copies
the video to verified source segments under `DIR/.xdis/av1-inputs`. It doesn't contact workers
or encode anything. Run again without `--prepare-only` to use the cached segments. Ready files
can encode while later files are still being prepared. Changing the source or chunk layout
invalidates the cache. The prepared segments are kept after the encode.

### Preserve HDR10+ and Dolby Vision

```sh
xdis av1 --host neo.local --preset 6 --output ~/av1 hdr-source.mkv
```

No HDR switch is needed. For 10-bit sources, xdis scans decoded frames for HDR metadata, including
HDR10+ that first appears after the opening frames. HDR10 mastering display values, content light
levels and the source color tags carry through to the output Matroska file. HDR10+ uses a recent
FFmpeg with metadata-capable libaom on every encoding host. For that encoder, `--preset` is 0–8
and `--lp` sets the thread count.

Supported Dolby Vision inputs are single-layer HEVC 8.1 (PQ) and 8.4 (HLG), and AV1 10.1 and 10.4
with the same respective base layers. The output is AV1 profile 10. The decoded RPU metadata is
verified in presentation order, even when a chunk starts inside the source GOP. Profile 5 and
dual-layer Profile 7 are not converted. Zone video filters are rejected for HDR. Zone grain
requires SVT-AV1 and is unavailable on the HDR10+ path.

xdis checks every encoded chunk and the joined file against the source before publishing. Missing,
altered or shifted HDR10+ or Dolby Vision frame metadata fails the job. This checks metadata and
timing, not whether the encoder generates byte-identical AV1 pictures.

### Target quality per scene

```sh
xdis av1 --host neo.local --target vmaf:93 --preset 6 --output ~/av1 video.mkv
xdis report ~/av1/video.av1.mkv
xdis report --json ~/av1/video.av1.mkv
```

With a target, scene mode keeps every detected cut. A long scene can be split at the chunk
length limit. An explicit `--method keyframes` or `--method whole` instead uses those spans as the
quality units. For each span, the workers encode up to four short probes of at most 48 consecutive
frames and the coordinator picks the highest tested CRF that meets the target. The search starts
at `--crf` and can be changed with `--quality-probes`. Probe results are checkpointed in the ledger.

`--percentile 5` is the default. It targets the low-quality tail of the per-frame scores, not
their mean. Use `--target xpsnr:35` to score each frame by its weakest color plane in dB, or
`--target ssimulacra2:80` with the JPEG XL `ssimulacra2` tool on each worker's PATH. Use the
same SSIMULACRA2 build across workers. VMAF uses the bundled v0.6.1 model and requires FFmpeg
with `libvmaf`. A host explicitly named by `--gpu-host DEST` (or `--gpu-host local`) uses
`libvmaf_cuda`, which requires a CUDA-enabled FFmpeg build and device. The final VMAF and XPSNR
scores cover every frame. SSIMULACRA2 uses the middle 48 frames at most.

The target guides the encode without blocking publication. If no probe reaches it, xdis uses
the best measured result. The final score can differ from the probe. The report flags any final
scene below target and keeps the trials, applied settings, frame range, encoded size, and host in
`FILE.quality.json`.

Pass `--zones zones.toml` to override settings after CRF selection. Zones cannot overlap, and
frame ranges are zero-based and end-exclusive. A range splits an existing span at its boundaries.
A `scene = 0` selector instead names the first planned scene span, before range splits. A filter
chain must preserve frame count, timing, and dimensions. Quality measures the filtered reference
when a zone applies filters.

```toml
[[zone]]
scene = 0
crf = 22
preset = 6
grain = 8
filters = "hqdn3d=1.5"

[[zone]]
start_frame = 1680
end_frame = 1920
crf = 19
```

Changing a zone's settings reuses unchanged spans and their probe results when the verified
chunk cache is still present. Final output is never overwritten in place.

### Build a rendition ladder

```sh
xdis ladder --spec ladder.toml --host neo.local --output ~/streams video.mkv
```

```toml
format = "both"       # "hls", "dash", or "both" (the default)
segment_seconds = 4  # 1–30 seconds, rounded to a shared source-frame grid
audio_kbps = 128     # one shared stereo AAC track from the first audio stream; 0 omits it

[[rendition]]
name = "720p"
width = 1280
height = 720
codec = "av1"
crf = 28
preset = 6

[[rendition]]
name = "360p"
width = 640
height = 360
codec = "av1"
crf = 34
preset = 6
```

Video uses exact, even output dimensions with aspect-preserving scaling and padding. In addition to
`av1` (SVT-AV1), choose `h264` (libx264) or `hevc` (libx265). AVC and HEVC presets run from 0
(`veryslow`) to 8 (`ultrafast`); 4 is `fast`. AV1 presets run from 0 to 12. All hosts must report
the same FFmpeg version and have every selected encoder. Each rendition uses the same flags on
every host, including a common keyframe interval even when the last segment is shorter.

Each rendition/segment pair is independently scheduled in the weighted fleet. After they all
verify, the coordinator packages once and checks the frame count, keyframe grid, segment alignment,
and shared audio duration. `OUTPUT/video.ladder/` contains `master.m3u8` for HLS and/or
`manifest.mpd` for DASH, the shared fragmented MP4 media, and `ladder.json` with per-chunk
provenance. Mixed codecs appear in separate DASH adaptation sets. The entire directory is published
at once without replacing an existing package. Verified chunks survive in `OUTPUT/.xdis/ladder`
so a failed packaging pass or a changed rendition does not require re-encoding completed work.

This path accepts progressive 8-bit SDR 4:2:0 sources on a zero-start CFR timeline. It does not
package HDR, other audio tracks, subtitles, or attachments. Use `xdis av1` for HDR preservation.
Use `--dry-run` to see the task grid without contacting workers, or
`xdis view --file OUTPUT/.xdis/live-ladder.json` to watch an active run.

## Requirements

- **Coordinator:** Linux. The library can sit on any local filesystem; the original deployment uses
  ZFS.
- **Workers:** Linux or macOS, reachable with passwordless ssh, with the job's tools installed. For
  `comics-avif`, that means `avifenc`, `avifdec` and ImageMagick.
- **xs-rs** on every machine for `run` and `xd` transfers. `xdis av1` uses direct SSH.
- Rust stable to build.

## Workspace

| Crate | Purpose |
|---|---|
| `xdis` | The CLI: coordinator, scheduler, worker, signals, live view, and `xd` |
| `xdis-proto` | Control-plane message types and the protocol version |
| `xdis-ledger` | The SQLite ledger: runs, units, tasks, attempts, sessions, commit intents |
| `xdis-jobs` | The job trait, `comics-avif` and per-file commands, and cancellable process groups |
| `xdis-zip` | ZIP planning, extraction, packing and verification for comics |
| `xdis-transport` | The transport trait, local staging, and xs-rs |

`scripts/check.sh` runs `cargo fmt --check`, `cargo clippy -D warnings` and the tests. The tests
include randomized Ctrl-C trials and fault injection at every step of a commit.

## Status

xdis is converting the 28,858-archive library across two Zen 4 machines (16 + 12 cores) as this is
written. The first chunked AV1 workflow is available with `xdis av1`. Planned next:

- worker source caches, hardware encoders, and rate and slot calibration;
- queuing several jobs per run.

## Video recipes and the default queue

Use `xdis video` when jobs have different track policies or need an indexed VapourSynth
frame source for QTGMC. A recipe is a TOML file that names its inputs, output directory,
workers, encoder settings, and audio and subtitle tracks. See the
[Vietnam War](examples/video/vietnam-war.toml) and
[World at War](examples/video/world-at-war.toml) examples. Track numbers start at zero
within their own stream type. Omit the list to include all tracks of that type.

```sh
xdis video plan vietnam-war.toml
xdis queue add vietnam-war.toml world-at-war.toml
xq                                   # status, ordering, and other jobs in the same default queue
xq log last -f
```

`xdis queue add` uses xq's default group, snapshots the resolved recipes, and depends on
the preceding job's success when you pass several recipes at once. Add `--after JOB`
to attach the first recipe to an existing xq job. Edit a TOML file to change new
submissions, not jobs already in the queue. `xdis video run RECIPE` runs it immediately
in the foreground without xq. xq needs to be installed on the coordinator.

To override the default `<source-stem>.av1.mkv` naming, add an `[output_names]`
table with entries like `"source.mkv" = "Series.S01E01.1080p.AV1-XDiS.mkv"`.
Use exact source basenames as keys and plain MKV filenames as values. A resumed
recipe moves a verified publication at its old default name without re-encoding.

Workers keep a resumable copy of the compressed source on disk and reuse a BestSource
index. QTGMC sees the continuous source across chunk boundaries. The encoder writes
only its assigned range. Set `schedule = "chunks"` to spread an episode across the fleet.
The default `schedule = "files"` leaves each episode whole and assigns it to one worker.
By default, both modes dispatch video for one episode at a time. For chunk batches,
`buffer_episodes` counts the current episode and the episodes staged ahead on each
enabled worker. Use `2` for one episode ahead or `3` for two ahead. This staging
also starts source indexing and subtitle preparation ahead of muxing.
xdis defaults to the remote mux worker for the shared BestSource index, with
the local worker as the fallback. Set `[index]` with `worker = "apollo"` to
choose the producer explicitly.
Set `workers = ["freya", "apollo"]` instead to assign successive episodes
to alternating producers. With two episodes buffered ahead, both producers can
build indexes in parallel while the current episode encodes.
Use `[index.overrides]` to map individual source filenames to a different
worker. Recipients check the copied index with BestSource. If their decoder
libraries are incompatible, BestSource rebuilds the index locally.
With the default `vspipe` setting, xdis uses an executable
`tools/vspipe-bestsource` in the configured VapourSynth runtime on each host
where that launcher is installed. This lets the fleet pin matching decoder libraries.
Once all current chunks are assigned,
spare worker slots can encode the next episode without waiting for the current
chunks to finish. Both episodes share each worker's slot and memory limits.
The coordinator can finish audio, subtitles, and muxing for the preceding episode
while the workers encode the next one.

To keep intermediate video I/O off the library disks, set `[mux]` with
`scratch = "/mnt/nvme/xdis"` in the recipe. The directory must already exist.
xdis stages the source there, collects all verified chunks there, and finishes
audio, subtitles, muxing, and verification there. Only the verified final file
is copied back to the library for atomic publication.

To use a remote NVMe collector instead, add `worker = "apollo"` and optionally
`remote_scratch = "~/.cache"` (the default). The worker must already be listed in
the recipe. Each chunk goes to that collector as soon as it verifies. Its own
chunks stay on the host. Other remote workers' chunks relay through the local
`scratch` directory using `xs`, never through the library. xdis returns and verifies the remote mux on
local scratch before publishing it. Size scratch space for all buffered sources,
their intermediate results, and any mux still in progress.

PGS extraction and Tesseract OCR run in the background as soon as a source is
planned, so the final mux can use prepared subtitle tracks. A remote NVMe
collector extracts PGS on that host. Add `remote_ocr_python` to `[mux]` to run
pgsrip/Tesseract on the collector too, with optional `remote_ocr_bin` and
`remote_tessdata` paths on that host. Otherwise OCR runs on the coordinator.
The final mux uses the prepared text, preserves already-text subtitles, and
handles audio once for the full episode. The
worker's completed chunks are checked again at the mux for packet count, frame rate,
track count and chapter timing rather than performing a second full AV1 decode.

The recipe backend is SDR-only and needs Python 3, FFmpeg, vspipe and BestSource on
participating hosts. QTGMC also needs havsfunc and its plugins. `qtgmc_runtime` can point
to a directory containing `python/` and `plugins/` on each host. Tesseract recipes
need pgsrip in `ocr_python` and the selected language models on the coordinator.
SSH workers use rsync by default, or xs-rs when NVMe mux scratch is configured.
Temporary copies and chunks are
removed after publication and kept on failure so the job can resume. Sources and
existing outputs are never overwritten.

For a local library catalog, `scripts/xdis-catalog.py` writes versioned TOML to
`xdis.txt` at the configured library root. It discovers finished recipe outputs,
files with xdis output names or quality reports in the configured scan roots, and
legacy collections registered in `~/.config/xcalibur/xdis-catalog.toml`. The
configuration takes a `library_root`, a list of relative `scan_directories`, and
optional `[[collections]]` entries with `name`, `directory`, and `glob` keys.
The example systemd user units in `systemd/xdis-catalog.*` refresh the catalog
every five minutes on a coordinator with its library mounted at `/mnt/raid6`.
Settings, including the observed SVT-AV1 build, live in each catalog folder
entry. When a folder contains different settings, its encodes reference named
folder profiles. New `xdis video` and `xdis av1` muxes carry their settings in
the video stream's `XDIS_ENCODE_SETTINGS` tag for the catalog to read.

```sh
xdis video slots "/media/encodes/The Vietnam War"
xdis video slots "/media/encodes/The Vietnam War" freya=5 apollo=4 windows=2
xdis view --file "/media/encodes/The Vietnam War/.xdis/live-av1.json"
```

Slot targets are live per-worker chunk limits. Increasing a target starts work when
there's enough available RAM. Decreasing it lets active chunks finish. A target of
zero pauses new work on that worker. These overrides live under the output directory
and do not change audio, video, or subtitle settings captured by xq.


## License

[MIT](../../LICENSE-MIT) or [Apache-2.0](../../LICENSE-APACHE), at your option, like the rest of the xcalibur suite.
The bundled [Netflix VMAF model](crates/xdis/src/av1/models/vmaf_v0.6.1.json) is licensed under
[BSD-2-Clause-Patent](crates/xdis/src/av1/models/LICENSE).
