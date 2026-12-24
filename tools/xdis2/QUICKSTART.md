# xdis2 quickstart

xdis2 encodes video to AV1 on all of your computers at once. You give it a season or a film. It
splits each file into short pieces, encodes the pieces on every machine, and puts one finished MKV
in your output folder.

This guide is for people who already encode with HandBrake and own more than one fast computer.

> **Status, December 2026:** xdis2 is still in development. You build it from source, and it runs on
> Linux (including Linux under WSL2 on Windows). Setting it up also needs a set of encoding tools
> that cannot be downloaded yet. [Step 3](#3-install-the-encoding-tools) explains this.

## The problem

HandBrake encodes on the computer it runs on. If you own three workstations, two of them sit idle.

You could install HandBrake on all three and share out the episodes by hand, but:

- **One file still uses one machine.** A slow film encode does not get faster because you own more
  computers.
- **The work never divides evenly.** The fastest machine finishes its episodes and stops while the
  slowest one still has hours left.
- **One encode often cannot fill a big CPU.** AV1 encoders stop gaining speed before they use 24 or
  32 threads.
- **Interruptions are expensive.** If a machine restarts at 90%, that file starts again from zero.
- **You do the bookkeeping.** You copy sources out, copy results back, and check that every machine
  used the same settings and the same encoder version.

If you have one computer, or only a few files to encode, keep using HandBrake. It is simpler.

## How it works

One computer is the **coordinator**. It holds your video files and your output folder, and it
decides what happens next. The other computers are **workers**. The coordinator can encode too.

```text
                        ┌─► workstation 1   pieces 1, 4, 7 … ─┐
 episode.mkv ─► coordinator ─► workstation 2   pieces 2, 5, 8 … ─► check ─► join ─► episode.av1.mkv
                        └─► coordinator     pieces 3, 6, 9 … ─┘
```

For each file, xdis2 does this:

1. **Plans.** It reads the source and decides the frame rate, the audio and subtitle tracks, and
   whether to deinterlace. Files it cannot handle correctly are refused now, not hours later.
2. **Indexes** the source on the coordinator. The index finds any exact frame.
3. **Sends** each worker only the part of the source that belongs to its next piece, over ssh. You do not
   need a network share. Interlaced files, and a few others that cannot be cut safely, go as a whole.
4. **Encodes** pieces of 100 seconds each. When a machine finishes a piece, it gets the next one, so
   a fast machine simply does more of them. A 45-minute episode is 27 pieces.
5. **Checks** the format, frame rate and exact frame count of every piece.
6. **Joins** the pieces with the audio, subtitles and chapters, checks the result, and moves it to
   your output folder.

**The joins do not cost quality.** xdis2 uses constant quality, like HandBrake's RF slider, so every
piece aims for the same quality and there is no bitrate to share out. Pieces are cut at exact
frames, and filters can see the frames on both sides of a cut.

**The CPUs stay busy.** Each machine runs several pieces at the same time. While one episode
encodes, the next ones are already being indexed. When the current episode has no pieces
left to give out, free machines start on the next episode.

**Interruptions cost little.** Finished pieces are kept. If a worker disappears, only the pieces it
was encoding are done again.

## HandBrake terms in xdis2

| In HandBrake | In xdis2 |
|---|---|
| RF (constant quality) | `crf`, on the same scale as HandBrake's SVT-AV1 encoder. Lower is better quality and bigger files. |
| Encoder preset | `preset`, also the SVT-AV1 scale. Lower is slower and compresses better. |
| A saved preset | A **profile** in `xdis2.toml` |
| The queue | A **queue**. You can have several, for example `tv` and `films`. |
| Start Encode | `xdis2 add` |
| Deinterlace | `deinterlace = "auto"`, which uses QTGMC on interlaced sources only |
| Audio and subtitle tabs | `audio` and `subtitles` in a profile or recipe |
| Simultaneous encodes | **Slots**: how many pieces one machine encodes at once |

Some things HandBrake does are missing: **burned-in subtitles, Dolby Vision, an exact file size, and any
codec other than AV1**. The README has [the whole list](README.md#what-it-cannot-do). Files with a variable frame rate are refused. HDR10 and HLG
are kept as they are; a Dolby Vision file becomes its HDR10 base layer, and `xdis2 plan` says what
is dropped.

## Set it up

You need:

- Linux on every machine, with the same CPU type (for example, all x86-64).
- SSH from the coordinator to each worker with a key. `ssh workstation1 true` must work without
  asking for a password.
- VapourSynth (`vspipe`) on every machine. Tesseract on the coordinator, if you want picture
  subtitles turned into text. `xdis2 plan` says which languages have no model yet, and how to get it.
- Free disk space on an SSD of every machine. For whole sources (interlaced files, or `staging = "whole"`), allow about
  four source files. Otherwise a worker holds only the pieces that it encodes and the next ones.

### 1. Build the programs

On the coordinator, in the top folder of this repository:

```bash
cargo build --release --locked -p xdis-cli -p xq
```

```bash
install -m755 target/release/xdis2 target/release/xq ~/.local/bin/
```

`xq` is the job queue that xdis2 uses. If an older `xq` is already running jobs on this computer, wait
until they finish, then restart its background service so that it uses the new version. Restarting it
stops running jobs.

Every machine must run the same build. `xdis2 fleet add`, below, copies it to a new worker. Each time you
rebuild xdis2, install it here again, restart the coordinator, and copy it to the workers:

```bash
xdis2 fleet upgrade
```

Pieces that run carry on under the old program. If the new one gives trouble, `xdis2 fleet upgrade --rollback`
brings the old one back.

### 2. List your machines

`xdis2 setup` does this step and steps 4 and 5 with a few questions, once you have the encoding tools of step 3. It
writes `hosts.toml` and `xdis2.toml`, checks this machine, and adds the workers you name. What is set already stays.
The rest of this section is for doing it by hand:

```bash
xdis2 setup
```

Create `~/.config/xcalibur/hosts.toml`. The machine without an `ssh` line is the coordinator.

```toml
[[host]]
name = "main"
roles = ["xdis"]

[host.xdis]
slots = 4
min_free_mib = 6000              # start no new piece below this much free memory

[[host]]
name = "workstation1"
ssh = "workstation1"             # what you type after "ssh"
roles = ["xdis"]

[host.xdis]
slots = 4
min_free_mib = 4500
scratch = "~/.cache"             # a folder on a fast disk
agent = "~/.local/bin/xdis2"     # the program you copied in step 1
xs = "~/.local/bin/xdis2"        # the same program also receives the files
# optional = true                # a machine that is often off: nobody is told when it goes offline
```

You need to write only the first block yourself. After step 3, one command does the rest for each worker that
`ssh` reaches without a password:

```bash
xdis2 fleet add workstation1
```

It looks at the machine, proposes slots, memory and a scratch folder (set your own with `--slots`, `--min-free` and
`--scratch`), copies the program and the runtime, and encodes two seconds of video. Only then does it add the block to
`hosts.toml`. If a step fails, it says what to fix; run the command again afterwards.

**How many slots?** Start with one for every 6 to 8 CPU threads, so 4 for a 24- or 32-thread CPU.
Allow about 1.6 GB of memory for each slot, or 3.5 GB when deinterlacing. You can change the number
while encodes run with `xdis2 fleet slots`; that change stays on top of this file until `xdis2 fleet reset`.

`xdis2 fleet tune workstation1` measures it: during a real encode it tries one slot fewer, the present number and one
more, each for three minutes in which nothing is copied, and shows the speed, free memory and temperature. It
recommends the fewest slots within 5 % of the fastest, and puts the number back unless you add `--apply`. The machine
needs enough chunks of one title left.
An edit of this file counts a moment after you save it.

### 3. Install the encoding tools

Every machine must encode with exactly the same FFmpeg, encoder and filters. xdis2 packs them into
one folder, called the **runtime**.

> **This step does not work from a fresh copy of the repository yet.** `runtime build` collects
> tools that must already be in `~/.local/share/xdis-war` on the coordinator, and nothing downloads
> them for you. If you do not have that folder, stop here.

Build the runtime. `fleet add` sends it to each new worker, and `fleet upgrade` sends a changed one:

```bash
xdis2 runtime build
```

### 4. Choose your settings

Create `~/.config/xcalibur/xdis2.toml`:

```toml
[fleet]
coordinator_scratch = "/fast-disk/xdis2"   # working space on the coordinator
# backup = "/other-disk/xdis2"             # daily copies of the ledger, instead of beside it

[queue.tv]
open = 3            # episodes in progress: one being joined, one encoding, one filling free slots
prepare_ahead = 0   # extra episodes to copy and index before they start
profile = "tv"

[profile.tv]
video = { crf = 23, preset = 4, deinterlace = "auto" }
audio = { mode = "opus", stereo_kbps = 192, surround_kbps = 384 }
subtitles = { mode = "copy" }
```

All audio and subtitle tracks are kept unless you choose some. `tracks = [0]` keeps the first one.

| Setting | Choices |
|---|---|
| `audio.mode` | `opus`, `copy` (keep the original), `none` |
| `subtitles.mode` | `copy`, `tesseract` (turn Blu-ray picture subtitles into text), `none` |
| `subtitles.prefer_text` | `true` keeps only the text subtitles when the source has any. Needs `mode = "tesseract"`. |
| `subtitles.style` | `plain` (SRT, the default) or `roboto`: white Roboto with a black outline, as ASS with the font in the file. Tracks in languages that Roboto has no letters for, such as Japanese or Arabic, stay SRT. |
| `video.deinterlace` | `auto`, `qtgmc`, `none` |
| `video.crop` | `none` (the default) or `auto`: black bars go when they are the same all through the file. `plan` says why bars stay. |
| `video.height` | `1080` makes a larger picture that high, and leaves a smaller one alone. It counts for the whole picture: a wide film without its bars becomes 1920x800. |
| `video.denoise` | `none` (the default) or `light`, for old film. Grain goes with the noise. |
| `video.script` | A VapourSynth script of your own, such as `"~/xdis2/clean.vpy"`. It gets the source as `clip` and changes that variable: `clip = vs.core.std.Median(clip)`. It must keep the size, the rate and the number of frames. `plan` checks this, and the text goes with the job. Its plugins must be in the runtime of every machine. |
| `video.pixel_format` | `"yuv420p10le"` for 10-bit output, `"yuv420p"` for 8-bit. If you leave it out, the output matches the source, or is 10-bit after deinterlacing. |
| `video.svt_av1_params` | Extra encoder options, like HandBrake's Advanced Options box: `"tune=0:film-grain=10"` |
| `track_names` | `"clean"` gives audio tracks names such as "English 5.1". `"source"` keeps the original names. This one goes on its own line, beside `video` and `audio`. |

By default there is a keyframe every 10 seconds. If you set `svt_av1_params`, the encoder chooses the
interval instead, unless you include `keyint` in the options.

### 5. Test every machine

```bash
xdis2 doctor
```

This encodes a two-second clip on each machine. Every line should say `ok`:

```text
workstation1
  reachable ok · Linux x86_64
  agent ok · …
  runtime ok · 2c13fefe8538cb6c
  FFmpeg ok · n9.1-34-g0cad0744d7-20261210
  scratch ok · …
  push ok · 109969 checked bytes
  encode ok · 100 checked AV1 frames
  pull ok · 115331 verified bytes and 100 AV1 frames
```

A line that says `failed` also says what to check.

## Encode a season

**Look first.** `plan` shows what would be made and starts nothing:

```bash
xdis2 plan -q tv -o /media/encodes/My-Show "/media/rips/My Show/Season 01"
```

```text
My Show  →  /media/encodes/My-Show
  My.Show.S01E01.Pilot.1080p.mkv
    → My.Show.S01E01.Pilot.1080p.av1.mkv
      1080p → 1080p23.98, 27 chunks, Opus 384k 5.1, copy pgs_subtitle
```

A **chunk** is one of the pieces described above. Check the tracks and file names here.

**Start it.** Use the same command with `add`:

```bash
xdis2 add -q tv -o /media/encodes/My-Show "/media/rips/My Show/Season 01"
```

You can close the terminal. The work continues in the background. Adding the same folder again is
safe: episodes that are already in the queue or finished are skipped.

**Watch it:**

```bash
xdis2 monitor
```

This shows the queues, the encodes that are running now beside the log, and every CPU core, the
graphics card and the power of each machine. Press `?` for the keys and `q` to leave. Leaving does
not stop the encodes. `xdis2 monitor --on main` shows and controls the same from another computer. For the waiting, finished and failed encodes, use `xdis2 queue`.

Finished episodes appear in the output folder one at a time. xdis2 never changes your source files
and replaces a file that is already in the output folder only when you say `--replace` and it made that file itself.

**Try one episode first.** Give `plan` and `add` a single file instead of a folder, then compare the
result with the source before you start a whole season.

## Use a recipe for anything special

A recipe is a small file that describes one show or film. Use one to pick tracks, change settings or
choose file names. Save this as `my-film.toml`:

```toml
name = "My Film"
input = ["/media/rips/my-film/title_t00.mkv"]
output = "/media/encodes/films"
profile = "tv"                        # start from this profile
video = { crf = 20 }                  # then change only this
audio = { tracks = [0] }              # the first audio track only

[output_names]
"title_t00.mkv" = "My Film (2024).mkv"
```

```bash
xdis2 plan my-film.toml
```

```bash
xdis2 add -q tv my-film.toml
```

Paths that do not start with `/` are read from the folder that the recipe is in.

To name a whole season by pattern, use `output_name` instead of `[output_names]`:

```toml
output_name = "{title}.S{season:02}E{episode:02}.{height}p.AV1.mkv"
```

This works when the source names contain the season and episode, such as `My.Show.S01E01.mkv`.

Files of a disc often have names such as `title_t03.mkv`. `names` proposes an episode for each one, from the season's
list on [TVmaze](https://www.tvmaze.com), the order of the files and their lengths. It sends TVmaze the name of the show
and nothing else:

```bash
xdis2 names --show "My Show" --season 2 -p tv -o /media/encodes/tv /media/rips/disc1 /media/rips/disc2
```

Check the list, because episodes of the same length can only be told apart by their order. After your `y` it writes a
recipe with the names, which you can correct before you add it. When the discs start later in the season, say so with
`--from 5`.

## Settings by the clock

A machine can have other settings at some hours. Put this under its `[host.xdis]` table in `hosts.toml`:

```toml
[[host.xdis.schedule]]
days = "mon-fri"      # or "sat,sun", or "daily", which is the default
from = "09:00"
to = "18:00"
slots = 2
yield = true
```

- It can set `slots`, `min_free_mib`, `cores`, `cpu`, `yield` and `bandwidth`. Outside its hours the other values count.
- The times are those of the machine's own time zone. If a machine does not say which one it has, the coordinator's
  counts; `time_zone = "Europe/Berlin"` in `[host.xdis]` names it.
- When `to` is earlier than `from`, it holds over midnight, and `days` are those on which it starts.
- Where two entries overlap, the later one counts. A change by hand (`xdis2 fleet set`) counts more than both, until
  `xdis2 fleet reset`.
- Fewer slots let running chunks finish. `slots = 0` starts no new ones.

`xdis2 fleet` shows what is next, such as `from 18:00: slots 6`.

## Step back while you use a machine

A Linux machine can make room when you work or play on it:

```toml
[host.xdis.busy]
cores = 4                 # and/or slots, cpu, yield, min_free_mib, bandwidth, or pause = true
others = 25               # when other programs use this much of the processor, in percent (25 without this line)
programs = ["blender"]    # or when one of these runs; Steam games and gamescope always count
quiet = "10m"             # back to normal after this time without them
```

- `cores` and `pause` work at once. Fewer `slots` let running chunks finish first.
- Paused chunks keep their memory, about 3.5 GiB for each at most. If a game needs it, use fewer slots instead.
- Encodes are not counted as other programs, and short peaks don't matter.
- `xdis2 fleet` and the monitor say why a machine has stepped back. `xdis2 fleet resume workstation1` makes it go on
  anyway, until it has been quiet for a while.
- In WSL only Linux programs are seen, not those of Windows.

## Keep a machine cool

In the machine's entry in `hosts.toml`:

```toml
[host.xdis]
max_temp = 85      # °C
max_watts = 300    # what the machine may draw
```

xdis2 gives the machine less of its processor while it is over, and more again slowly. For all machines together, put
`max_watts = 900` under `[fleet]` in `xdis2.toml`: the power goes where it makes the most frames. `xdis2 fleet` says
when a machine has no sensor for a limit. This works best with the control group that `cpu=50%` uses (see below).

## More or fewer encoder threads on a machine

`lp = 5` in a machine's `[host.xdis]` entry replaces the profile's `video.lp` there, from 1 to 6, for chunks that start
from then on. The made file is the same with every number. `xdis2 fleet tune` can tell what it did for the speed.

## Copy sources between workers

Machines that get whole sources (`staging = "whole"`, or a film that cannot be cut into pieces) can take them from each
other, so that this machine sends each one once. Name the ssh address of a worker as the others see it:

```toml
[host.xdis]
peer = "me@192.168.1.5"
```

The other workers must be able to log in there without a question: try `ssh me@192.168.1.5 true` on each of them once.
When that does not work, the source comes from this machine as before.

## Queue new files by themselves

Name the folder in `xdis2.toml`, and where its files go:

```toml
[[watch]]
folder = "/mnt/raid6/incoming"
output = "/mnt/raid6/encoded"
queue = "tv"
profile = "tv"          # optional, as name = "My Show" is
```

`recipe = "~/recipes/show.toml"` instead of `folder` and `output` watches the recipe's own input.

```bash
xdis2 watch
```

It looks once a minute, and queues a file that has not changed for two minutes. A file that cannot be encoded is
reported once, and again when the file or the settings change. The output must be outside the watched folder.
`xdis2 watch --once` looks one time, and `xdis2 service install` keeps it running when a folder is named.

## Move the coordinator to another machine

When another machine should lead the fleet, for example because this one is switched off at night:

```sh
xdis2 coordinator move workstation1 --check
xdis2 coordinator move workstation1
```

The first command only says whether it can. The other machine needs its own `hosts.toml`, where it has no `ssh` and this
machine has one, its own `xdis2.toml`, and the library and the output folders under the same paths. The second hands over
the ledger, the checked chunks and the queue. Chunks that run carry on. After it, use `xdis2` on the other machine.

With systemd, turn the socket off here with `systemctl --user disable --now xdis2.socket`, and run
`xdis2 service install` there.

If the connection breaks in the middle, run the same command again. `xdis2 coordinator keep` takes the ledger back if
the other machine does not have it yet.

## While it runs

| You want to | Command |
|---|---|
| Have a workstation's whole processor at once | `xdis2 fleet pause workstation1 --for 2h` |
| Half the heat, on any cores | `xdis2 fleet set workstation1 cpu=50%`. `xdis2 fleet` says how: by a control group, for which `loginctl enable-linger` must be on there, or by fewer cores |
| Keep two cores for yourself, and let your programs go first | `xdis2 fleet set workstation1 cores=-2 yield=on` |
| Keep more memory free | `xdis2 fleet set workstation1 min-free=6G` |
| Have fewer slots in working hours | a [schedule](#settings-by-the-clock) in `hosts.toml` |
| Use a workstation for something else | `xdis2 fleet drain workstation1` |
| Give it back | `xdis2 fleet resume workstation1` |
| Use fewer or more slots | `xdis2 fleet slots workstation1=2` |
| Find out whether another slot helps | `xdis2 fleet tune workstation1` |
| Go back to the slots in `hosts.toml` | `xdis2 fleet reset workstation1` |
| Take a workstation out of the fleet for good | `xdis2 fleet remove workstation1`, or `x` in the monitor |
| Pause or continue a queue | `xdis2 queue pause tv`, `xdis2 queue resume tv` |
| Find job numbers | `xdis2 job list` |
| Stop one episode | `xdis2 job stop 3` |
| Start it again and keep its finished pieces | `xdis2 job retry 3` |
| See why a job failed | `xdis2 job log 3`, `xdis2 job show 3` |
| Encode an episode sooner | `xdis2 job move 7 --before 4` |

`drain` lets the machine finish the pieces it has started. It gets no new ones until you resume it.
`remove` does the same, then deletes what xdis2 made on the machine and takes it out of `hosts.toml`;
add `--now` to stop its pieces, or `--keep-files` to delete nothing.

Edit `hosts.toml` or `xdis2.toml` at any time: the coordinator reads them again a moment later. If
there is a mistake in them, nothing changes and `xdis2 fleet` says what is wrong.

## If something is wrong

- **A machine is doing nothing.** Run `xdis2 fleet`, then `xdis2 doctor workstation1`. Copying and
  indexing the first episode can take several minutes before encoding starts.
- **A machine has free slots but starts nothing.** It may be short of memory. Lower its `slots`, or
  lower `min_free_mib` if you set it too high.
- **`protocol error` while copying files.** The worker has a different build of xdis2. Copy the
  current one to it again, as in step 1.
- **The CPU is not fully used.** Add a slot and watch free memory: `xdis2 fleet slots main=5`.
- **The working disk is filling up.** Source copies stay on each machine until free space drops below
  4 GB, and then unused ones are deleted. To delete them sooner, set a higher limit in that machine's
  `[host.xdis]`, for example `min_scratch_free_mib = 100000` for about 100 GB. Machines without
  `library` get only the part of each source they encode, a chunk at a time, and delete it when
  the chunk is done; QTGMC jobs still send whole sources. `staging = "whole"` there sends whole
  sources instead, or `xdis2 fleet set workstation1 staging=whole` while it runs.
- **`plan` refuses a file.** The reason is on the next line. `add` queues nothing until every file in
  the list is accepted, so leave that file out or fix it.
- **`already exists without a matching publication receipt`.** The output folder has a file with that
  name that xdis2 did not make. Move it, or choose another name.

## More detail

- `xdis2 help` and `xdis2 help <command>` list every option.
- [The reference](docs/README.md#look-something-up) has every setting of `xdis2.toml`, `hosts.toml` and recipes, with its default.
- [docs/events.md](docs/events.md) covers the monitor, notifications and the event stream.
