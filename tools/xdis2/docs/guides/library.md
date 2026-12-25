# Finished files

## Are they still intact?

xdis2 remembers the size and a checksum of every file that it finished. This reads them all again:

```bash
xdis2 verify
```

It names each file that is missing or has changed. `--decode` also plays every file from start to end, on all your
machines, which finds damage that was there from the beginning. Give a title or a job number to check less.

If you changed a file yourself, for example its tags, it is reported as changed. That is correct, and nothing is done to it.

## Encode a title again

You would like the season smaller after all. Change the profile, then add the same folder with `--replace`:

```bash
xdis2 add --replace -o /media/encodes/My-Show "/media/rips/My Show/Season 01"
```

- Each new file takes the place of the old one only when it is done and checked. Until then you can watch the old one.
- The old file goes to the trash, or to the folder of `--keep-old`. Make sure that there is room for both.
- Only files that xdis2 made, and that are unchanged, are replaced.
- When you changed only the audio, subtitles or names, the finished video is used again, and it takes minutes. The
  [reference](../reference/xdis2-toml.md#video) says which settings need a new video.

To correct or read again only the subtitles, use [`xdis2 redo subtitles`](subtitles.md#correct-what-was-read-wrongly).

## What did it cost?

```bash
xdis2 report "My Show, season 1"
```

It has the size before and after, the hours, each machine's share, where the time went, and what had to be done twice.
Write the title as `xdis2 queue` shows it.

- `--price 0.32` adds the price of the energy, when you pay 0.32 for a kilowatt hour. For this a machine must have a
  reading of its power; a [meter at the wall](monitor.md#add-a-power-meter-or-another-sensor) is the best one.
- `--html > report.html` makes a page to open in a browser, and `--json` is for programs.

For an invented season, with `--price 0.32`:

<!-- made by a test: report -->
```text
My Show, season 1
  3 of 3 episodes published
  25.2 GiB → 6.6 GiB (26%)
  2h, 27.0 frames a second
  energy: 1.85 kWh, costs 0.59

Episodes
  episode               size                     time  fps per slot  energy
  My Show - S01E01.mkv  8.2 GiB → 2.1 GiB (26%)  51m   8.2           0.61 kWh, costs 0.20
  My Show - S01E02.mkv  7.9 GiB → 1.9 GiB (24%)  52m   8.2           0.58 kWh, costs 0.19
  My Show - S01E03.mkv  9.1 GiB → 2.6 GiB (29%)  53m   8.2           0.66 kWh, costs 0.21

Machines
  machine       share  chunks  fps per slot  energy
  workstation1  58%    47      8.5           1.02 kWh, costs 0.33
  main          25%    20      7.9           0.51 kWh, costs 0.16
  workstation2  17%    14      7.6           0.32 kWh, costs 0.10

Where the time went, added up over all slots
  machine       copying  indexing  encoding  joining  idle
  workstation1  5m33s    2m28s     3h42m     1m7s     7m24s
  main          2m33s    1m8s      1h42m     31s      3m24s
  workstation2  1m48s    48s       1h12m     22s      2m24s
  all           9m54s    4m24s     6h36m     1m59s    13m12s

Retries
  what                    times  reason
  encode on workstation2  1      the machine went offline
```

And as a page:

<img src="../../assets/report.svg" alt="The same report as a web page, with tables for the episodes, the machines, the time spent and the retries" width="100%">

## Has a machine become slower?

```bash
xdis2 report --speed
```

It shows how fast each machine encoded in each of the last 12 weeks, for pictures of the same height, and what changed
there: another xdis2, runtime or settings. If the speed fell without a change, look at its temperature first.

---

Next: [The coordinator](coordinator.md) · [All pages](../README.md)
