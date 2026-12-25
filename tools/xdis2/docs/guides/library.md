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

## Has a machine become slower?

```bash
xdis2 report --speed
```

It shows how fast each machine encoded in each of the last 12 weeks, for pictures of the same height, and what changed
there: another xdis2, runtime or settings. If the speed fell without a change, look at its temperature first.

---

Next: [The coordinator](coordinator.md) · [All pages](../README.md)
