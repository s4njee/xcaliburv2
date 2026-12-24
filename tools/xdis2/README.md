<div align="center">

# xdis2

**Encode video to AV1 on all of your computers at once.**<br>
Give it a season or a film. It splits every file between your machines and gives back one finished MKV per episode.

[![Rust 1.100+](https://img.shields.io/badge/rust-1.100%2B%20·%20edition%202024-DC143C?style=flat-square&logo=rust&logoColor=white)](https://www.rust-lang.org)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-DC143C?style=flat-square)](#license)
[![Platform](https://img.shields.io/badge/platform-Linux%20·%20WSL2-2b2d33?style=flat-square&logo=linux&logoColor=white)](#what-it-cannot-do)
[![Video](https://img.shields.io/badge/video-SVT--AV1-2b2d33?style=flat-square)](https://gitlab.com/AOMediaCodec/SVT-AV1)
[![Transport](https://img.shields.io/badge/transport-plain%20ssh-2b2d33?style=flat-square&logo=gnubash&logoColor=white)](#how-it-works)
[![Status](https://img.shields.io/badge/status-in%20development-e6a700?style=flat-square)](#status)

[Why](#why) ·
[How it works](#how-it-works) ·
[Quick start](#quick-start) ·
[Usage](#usage) ·
[When things go wrong](#when-things-go-wrong) ·
[Tech stack](#tech-stack) ·
[Status](#status) ·
[Architecture](ARCHITECTURE.md)

<br>

<img src="assets/monitor.svg" alt="The xdis2 monitor: one queue with its progress, three open episodes, a log, and a panel for each of two machines with the load of every core, temperatures, memory, network and disk" width="100%">

<sub>The monitor, drawn by the program from an invented fleet. <code>workstation2</code> has stepped back, because somebody uses it.</sub>

</div>

---

## Why

AV1 makes small files that look good, and takes hours to make them. If you own three fast computers, two of them
sit idle while the third one encodes.

You can share out the episodes by hand, but one file still uses one machine, the fastest machine runs out of episodes
first, and one encode cannot even fill a big CPU. If a machine restarts at 90%, that file starts again from zero.

xdis2 shares out **pieces of 100 seconds** and not files:

|  | An encoder on one computer | **xdis2** |
|---|---|---|
| One file uses | one computer | **every computer** |
| A fast and a slow machine | you divide the work | **each takes the next piece when it is ready** |
| A CPU with many cores | one encode leaves cores idle | **several pieces at once** |
| After a crash | the file starts again | **finished pieces are kept** |
| Settings and encoder versions | you keep them equal | **checked; a machine that differs gets no work** |
| A file that cannot be encoded correctly | you find out at the end | **refused before anything starts** |
| The finished file | you check it | **every frame is counted before it gets its name** |

If you have one computer, or a few files to encode, use [HandBrake](https://handbrake.fr). It is simpler.
[Av1an](https://github.com/rust-av/Av1an) also encodes in pieces, and fills the cores of one machine well.

## How it works

One computer is the **coordinator**. It holds your videos and decides what happens next. The others are
**workers**, reached over plain ssh: no server to install, no open port and no shared folder. The coordinator
can encode too.

```mermaid
flowchart LR
  S["episode.mkv"] --> P["plan"]
  P --> A["this machine<br>pieces 3, 6, 9 …"]
  P --> B["workstation 1<br>pieces 1, 4, 7 …"]
  P --> C["workstation 2<br>pieces 2, 5, 8 …"]
  A --> K["check"]
  B --> K
  C --> K
  K --> J["join"] --> O["episode.av1.mkv"]
```

1. **Plan.** It reads the source and decides the frame rate, the tracks and whether to deinterlace. A file that it
   cannot handle correctly is refused now.
2. **Index** it once on the coordinator, so that every frame can be found exactly.
3. **Send** each machine only the parts of the source that it encodes, and check their frames there. Some files still go
   as a whole, such as interlaced ones.
4. **Encode** the pieces, several at a time on each machine. Filters see the frames on both sides of a cut, and
   every piece aims for the same quality, so the joins do not show.
5. **Check** the format, the frame rate and the exact number of frames of every piece.
6. **Join** them with the audio, subtitles and chapters, check the result, and put it in your output folder. An existing
   file is replaced only when you ask for it (`--replace`), and your sources are never changed.

While one episode encodes, the next ones are already being prepared, and take over any free slot.

[ARCHITECTURE.md](ARCHITECTURE.md) explains why it is built this way, and what that costs.

## Quick start

> [!IMPORTANT]
> You cannot set up xdis2 from a fresh copy of this repository yet. It needs a set of encoding tools (the *runtime*)
> that nothing downloads for you. See [Status](#status).

The [quick start guide](QUICKSTART.md) goes through every step, for people who know HandBrake. In short, build
xdis2 and its job queue in the top folder of the repository:

```bash
cargo build --release --locked -p xdis-cli -p xq
```

```bash
install -m755 target/release/xdis2 target/release/xq ~/.local/bin/
```

With the runtime in place, `xdis2 setup` asks a few questions and writes the settings for you. By hand, list your
machines in `~/.config/xcalibur/hosts.toml`. The one without an `ssh` line is the coordinator:

```toml
[[host]]
name = "main"
roles = ["xdis"]

[host.xdis]
slots = 4                        # pieces at once
min_free_mib = 6000              # memory to leave free for you

[[host]]
name = "workstation1"
ssh = "workstation1"             # what you type after "ssh"
roles = ["xdis"]

[host.xdis]
slots = 4
min_free_mib = 4500
scratch = "~/.cache"             # a folder on a fast disk
agent = "~/.local/bin/xdis2"
xs = "~/.local/bin/xdis2"
```

`fleet add` writes a worker's entry for you, once `ssh workstation1` logs in without a password. It copies the program
and the runtime, encodes two seconds of video there, and changes `hosts.toml` only if all of that worked:

```bash
xdis2 fleet add workstation1
```

Check every machine at any time:

```bash
xdis2 doctor
```

## Usage

See what would be made. This starts nothing:

```bash
xdis2 plan -o /media/encodes/My-Show "/media/rips/My Show/Season 01"
```

Start it. You can close the terminal afterwards, and adding the same folder twice does no harm:

```bash
xdis2 add -o /media/encodes/My-Show "/media/rips/My Show/Season 01"
```

Watch it, here or from another computer:

```bash
xdis2 monitor
```

| You want to | Command |
|---|---|
| Have the whole machine this second, and continue later | `xdis2 fleet pause workstation1 --for 2h`, `xdis2 fleet resume workstation1` |
| Leave room on a slow network | `xdis2 fleet set workstation1 bandwidth=50M` |
| Keep working on a machine that encodes | `xdis2 fleet set workstation1 yield=on cores=-2` |
| Have a machine to yourself once its pieces are done, and give it back | `xdis2 fleet drain workstation1`, `xdis2 fleet resume workstation1` |
| Encode fewer or more pieces at once | `xdis2 fleet slots workstation1=2` |
| Send a machine whole sources, not pieces | `xdis2 fleet set workstation1 staging=whole` |
| Go back to the settings in `hosts.toml` | `xdis2 fleet reset workstation1` |
| Choose a quality and film grain by eye | `xdis2 compare FILE --crf 16,20,24,28 --film-grain 0,8` (`--save tv` keeps the choice in a profile) |
| Hear how large a season will be, before it starts | `xdis2 plan --estimate …` |
| Aim for a quality, and let xdis2 find the CRF | `xdis2 add … --vmaf 94` (`--max-size 2G` limits each file) |
| See subtitle lines that may be read wrongly, with their pictures | `xdis2 job doubts JOB --html > doubts.html` |
| Put a subtitle line right | `xdis2 job correct JOB 0:12:03.5 "First row" "Second row"`, then `xdis2 redo subtitles JOB` |
| Read picture subtitles of finished files again | `xdis2 redo subtitles TITLE` (nothing is encoded) |
| Check that finished files are unchanged | `xdis2 verify` (`--decode` also plays them) |
| Encode a finished season again with other settings | `xdis2 add … --replace` (`--keep-old DIR` instead of the trash) |
| See what a title took, on which machines | `xdis2 report TITLE` (`--price 0.32`, `--html`, `--json`) |
| See whether a machine has become slower | `xdis2 report --speed` |
| Copy the ledger, or go back to a copy | `xdis2 ledger backup`, `xdis2 ledger restore` |
| Copy a new build of xdis2 to every worker | `xdis2 fleet upgrade` (`--rollback` goes back) |
| Take a machine out of the fleet and delete what xdis2 made there | `xdis2 fleet remove workstation1` |
| Pause a queue and continue it | `xdis2 queue pause tv`, `xdis2 queue resume tv` |
| Encode an episode sooner | `xdis2 job move 7 --before 4` |
| Stop an episode, and go on later | `xdis2 job stop 3`, `xdis2 job retry 3` |
| Find out why one failed | `xdis2 job show 3`, `xdis2 job log 3` |
| Follow it from a script | `xdis2 events --json` |

### Settings

Settings go into **profiles** in `~/.config/xcalibur/xdis2.toml`, and a queue can have one:

```toml
[queue.tv]
open = 3                         # episodes in progress at once
profile = "tv"

[profile.tv]
video = { crf = 23, preset = 4, deinterlace = "auto" }
audio = { mode = "opus", stereo_kbps = 192, surround_kbps = 384 }
subtitles = { mode = "copy" }
```

A **recipe** is a small file for one show or film that changes some of them, picks tracks and names the output.
Give it to `plan` and `add` in place of a folder:

```toml
name = "My Show, season 1"
input = ["/media/rips/My Show/Season 01"]
output = "/media/encodes/My-Show"
output_name = "{title}.S{season:02}E{episode:02}.{height}p.AV1.mkv"
profile = "tv"
video = { crf = 20 }
audio = { tracks = [0] }
```

| | |
|---|---|
| **Video** | AV1 at constant quality, 8 or 10 bit, with any SVT-AV1 option, film grain included |
| **Interlaced sources** | QTGMC, at the full field rate |
| **Black bars** | Cropped with `crop = "auto"`, when they are the same all through the file. Copied Blu-ray subtitles move with the picture |
| **Smaller or cleaner** | `height = 1080` scales a 4K source down, and `denoise = "light"` calms old film |
| **HDR** | HDR10 and HLG kept in 10 bits, with their mastering display and light levels |
| **Audio** | Opus, or copied. All tracks or the ones you choose |
| **Subtitles** | Copied, or Blu-ray pictures read as text |
| **Queues** | As many as you like, with priorities and weights, all sharing the same machines |

### What it cannot do

- **Variable frame rates.** Such files are refused.
- **Dolby Vision and HDR10+.** HDR10 and HLG are kept, with their mastering data. A Dolby Vision file is encoded as its
  HDR10 (or HLG) base layer, and its dynamic metadata is dropped; `xdis2 plan` says so. Profile 5 is refused.
- **Burned-in subtitles.**
- **Making a picture larger.** `height` only makes it smaller.
- **Any codec but AV1, or any encoder on a graphics card.**
- **Workers on macOS or Windows itself.** Linux under WSL2 works. All machines need the same type of CPU.
- **An exact file size.** Quality is constant, and the size follows from it. With `--vmaf`, `--max-size` sets a limit, by
  samples taken before the encode.

## When things go wrong

| Event | What happens |
|---|---|
| A worker crashes or restarts | Its unfinished pieces go to other machines. Finished ones are kept |
| The network drops for a moment | The encodes carry on, and are picked up when it returns |
| The coordinator is killed | Encodes on every machine carry on. The next start adopts them |
| You close the terminal | Nothing. The work does not depend on it |
| A machine is short of memory | It gets no new piece until there is enough |
| A piece comes out wrong | It is encoded again, on another machine if there is one |
| A source changes during the encode | Nothing is published, and the episode fails with the reason |
| The power fails while a file is being published | The next start finishes the job or undoes it. There is never half a file |
| The output name is taken | The file that is there stays as it is |

Most of this is tested without real machines or encoders: the tests kill the coordinator, fail pieces and change the
source, with small stand-ins for ssh and FFmpeg. Run the checks from this folder:

```bash
./scripts/check.sh
```

## Tech stack

| Layer | Technology | Used for |
|---|---|---|
| Language | Rust, edition 2024 | One program: coordinator, agent, monitor and command line |
| Encoder | [SVT-AV1](https://gitlab.com/AOMediaCodec/SVT-AV1) in [FFmpeg](https://ffmpeg.org) | AV1 video, Opus audio, joining |
| Frames | [VapourSynth](https://www.vapoursynth.com) with [BestSource](https://github.com/vapoursynth/bestsource) | Opening any exact frame of the source |
| Deinterlacing | QTGMC (havsfunc) | Interlaced sources |
| Subtitles | PP-OCRv5 and [Tesseract](https://github.com/tesseract-ocr/tesseract) | Reading Blu-ray subtitles |
| State | [SQLite](https://sqlite.org), write-ahead log | Episodes, pieces, machines, events |
| Queue | [xq](../xq/README.md) | Order, priority, pausing, retries |
| Transport | ssh and the engine of [xs](../../xs/README.md) | Control messages and checked file copies |
| Checksums | XXH3-128 | Every file that moves between machines |
| Screen | [ratatui](https://ratatui.rs) | The monitor |

## Project layout

```text
xdis2/
├── crates/       the nine crates below
├── docs/         the event stream, the monitor and notifications
├── scripts/      checks, a rehearsal on real machines, the subtitle reader's installer
├── assets/       the monitor picture and the subtitle fonts
└── plan.md       the design, the stories and what is left
```

| Crate | What it holds |
|---|---|
| `xdis-core` | Settings, recipes, names, the plan of an encode and its states. No files, no network |
| `xdis-sched` | The scheduler: one function from the state of the fleet to a list of actions |
| `xdis-wire` | The messages between coordinator, agents and clients |
| `xdis-store` | The ledger in SQLite |
| `xdis-pipeline` | Reading sources, the exact commands, and the checks on their results |
| `xdis-agent` | Running tasks on one machine, detached, with progress and telemetry |
| `xdis-fleet` | The coordinator: sessions, copies, leases, publishing |
| `xdis-monitor` | The monitor's screen |
| `xdis-cli` | The `xdis2` program |

## Documentation

- [QUICKSTART.md](QUICKSTART.md): setting it up and encoding a season, with HandBrake's terms translated.
- [ARCHITECTURE.md](ARCHITECTURE.md): how and why it works, and the alternatives.
- [docs/events.md](docs/events.md): the monitor, notifications and the event stream.
- [docs/README.md](docs/README.md): the map of all pages, with every setting, command and file.
- [backlog.md](backlog.md): open work on the program.
- [backlog-docs.md](backlog-docs.md): what these pages still lack.
- [plan.md](plan.md): the design, its decisions and the finished stories.

`xdis2 help <command>` lists every option, as [commands.md](docs/reference/commands.md) does.

## Status

**In development, December 2026.** xdis2 is the rebuild of the video part of [xdis](../xdis/README.md), and will
take over its name. Until then the program is called `xdis2`, and xdis still does comics, file commands, Dolby Vision and
quality ladders.

It already does real work. In its first 42 hours on three machines it published 194 files: 5,491 pieces, 12.9 million
frames, 1.6 TB of sources and 639 GB of output.

What is missing before others can use it:

- **The runtime.** `xdis2 runtime build` packs tools that must already be in `~/.local/share/xdis-war`, and
  nothing puts them there.
- **Packages.** You build it from source, and copy it to the workers again after each build.

## License

[MIT](../../LICENSE-MIT) or [Apache-2.0](../../LICENSE-APACHE), at your option.
