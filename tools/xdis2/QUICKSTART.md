# The first encode

From the installed programs to one finished episode on one machine, then on several, then a whole season.

> [!IMPORTANT]
> xdis2 is in development. You cannot install it from a fresh copy of this repository yet, because it needs a set of
> encoding tools that nothing downloads for you. [Install](docs/install.md#2-install-the-runtime) says which step fails.

**Before you start:** the programs and the runtime are on the computer that has your videos ([install](docs/install.md),
steps 1 and 2). If you know HandBrake, [this table](docs/coming-from-handbrake.md) translates its words.

## Five words

- The **coordinator** is the computer with your videos. It leads, and can encode too.
- A **worker** is another computer that encodes for it, over ssh.
- A **chunk** is a piece of a video, 100 seconds long. A 45-minute episode has 27.
- A **slot** is room for one chunk. A machine with 4 slots encodes 4 chunks at once.
- The **runtime** is the set of encoding tools, which must be the same on every machine.

## 1. Set up this computer

```bash
xdis2 setup
```

It asks a few questions, and proposes an answer to each. Press Enter to take it. Name no other machines yet. Then it
checks this computer, and every line should say `ok`:

```text
main
  reachable: ok, local host
  agent: ok, …
  runtime: ok, 2c13fefe8538cb6c
  FFmpeg: ok, n9.1-34-g0cad0744d7-20261210
  scratch: ok, …
  push: ok, 109969 checked bytes
  encode: ok, 100 checked AV1 frames
  pull: ok, 115331 verified bytes and 100 AV1 frames
```

**If a line says `FAILED`**, it also says why. [This table](docs/troubleshooting.md#doctor-says-failed) has the cures.
Run `xdis2 setup` again afterwards; what is done already stays.

## 2. Look at one episode

`plan` shows what would be made, and starts nothing:

```bash
xdis2 plan -o /media/encodes/My-Show "/media/rips/My Show/Season 01/My.Show.S01E01.Pilot.1080p.mkv"
```

```text
My Show  →  /media/encodes/My-Show
  My.Show.S01E01.Pilot.1080p.mkv
    → My.Show.S01E01.Pilot.1080p.av1.mkv
      1080p → 1080p23.98, 27 chunks, Opus 512k 5.1, copy pgs_subtitle
```

The last line has the picture before and after, the number of chunks, the audio and the subtitles.
[Titles and names](docs/guides/titles.md#read-the-plan) explains every part.

**If it says `refused:`**, xdis2 cannot encode this file correctly. The reason is on the same line, and
[here](docs/troubleshooting.md#plan-refuses-a-file) is what to do.

## 3. Encode it

The same command with `add`:

```bash
xdis2 add -o /media/encodes/My-Show "/media/rips/My Show/Season 01/My.Show.S01E01.Pilot.1080p.mkv"
```

You can close the terminal now. The work goes on in the background. Watch it:

```bash
xdis2 monitor
```

<img src="assets/monitor.svg" alt="The monitor: queues at the top, encodes and a log in the middle, and a panel for each machine" width="100%">

First the source is indexed, which can take a few minutes. Then the bars of the processor fill up. `?` shows the keys,
and `q` leaves without stopping anything.

**If nothing happens after some minutes**, `xdis2 fleet` says [why a machine is idle](docs/troubleshooting.md#a-machine-does-nothing).

When the episode is done, it appears in `/media/encodes/My-Show`. Every frame has been counted before that. **Compare it
with the source** before you encode a season. If you want another quality, [compare several](docs/guides/quality.md) on
short samples.

## 4. Add a second computer

It needs Linux, `vspipe`, and ssh with a key. This must not ask you anything:

```bash
ssh workstation1 true
```

Then:

```bash
xdis2 fleet add workstation1
```

This copies the programs and the runtime there and encodes two seconds. Only when all of that works does the computer
join. It ends with a line such as:

```text
workstation1 is in /home/you/.config/xcalibur/hosts.toml
```

**If it fails**, it says which check. Repair that, and run the command again.
[Add, change and remove machines](docs/guides/machines.md) has more, also for Windows.

## 5. Encode the season

```bash
xdis2 add -o /media/encodes/My-Show "/media/rips/My Show/Season 01"
```

The episode that you have already is skipped. Every machine takes the next chunk whenever it has a free slot, so a
faster one does more. Finished episodes appear one at a time.

New episodes later? Run the same command again.

## Three commands for every day

You need a computer for yourself:

```bash
xdis2 fleet pause workstation1 --for 2h
```

You work on it while it encodes:

```bash
xdis2 fleet set workstation1 yield=on cores=-2
```

An episode failed, and you want to know why:

```bash
xdis2 job list
```

`xdis2 job show 3` then has the reason for number 3, and `xdis2 job retry 3` goes on with what is finished.

## Where to go from here

- [Use a machine while it encodes](docs/guides/limits.md): slots, cores, hours, heat, and stepping back by itself.
- [Quality, size and picture](docs/guides/quality.md): choose with your eyes, black bars, HDR, film grain.
- [Subtitles](docs/guides/subtitles.md): turn Blu-ray pictures into text.
- [Queues and watch folders](docs/guides/queues.md): films before series, and new files by themselves.
- [All pages](docs/README.md)
